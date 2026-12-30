// Added for Aere Agents.
//! What agents change about their project (`docs/project-changes.md`). An
//! agent asks for a tool, a skill, other instructions or models with
//! `project_setup`; here that is looked at, asked about, made, kept and taken
//! back.
//!
//! The person decides, for each project: "Ask me" (from the start), "By
//! themselves" or "Never". Asked, a card shows the whole change, and only
//! [`Core::allow_change`] says yes to it: no other answer does, whoever gives
//! it. A tool is always asked about, since the engine itself runs it, outside
//! the agent's own sandbox and permissions.
//!
//! Everything made is in the project's `changes.json` with what it takes to
//! undo it, written down before it is begun. Undo takes back only what the
//! agent did: what somebody changed since stays. A key the person typed on the
//! card goes into the project and nowhere else.
//!
//! There is no word in the tool for a permission mode, nor for whether the
//! person is asked.

use crate::agent_limits::one_line;
use crate::forks::harness_display;
use crate::project_servers::found_in;
use crate::project_tools::Done;
use crate::projects::{body_with, wire};
use crate::thread::ThreadCmd;
use crate::{Core, CoreResult, ErrorBody, ErrorCode, internal, lock};
use aere_kit::{Draft, Kit, Refusal, Written};
use aere_tools::answer::setup::{self as words, Now, Runs, Thing};
use aere_tools::{Agent, Models, Setup, hides_text};
use aere_wire::CardKind;
use loft_protocol::project_change::Role;
use loft_protocol::project_models::{Seat, automatic, has_automatic, offered, without_notes};
use loft_protocol::{
    ASKED_WITH, AgentsMay, CHANGE, ChangeState, HarnessId, ItemBody, ItemId, MadeChange, ModelInfo,
    NewInstructions, NewModel, NewSkill, NewTool, PROJECT_SETUP, Project, ProjectChange,
    ProjectDefaults, ProjectId, RequestId, RequestStatus, Response, SecretString, Thread, ThreadId,
};
use loft_store::now_ms;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;
use uuid::Uuid;

/// So many nobody was asked about, since the person last wrote in the
/// project. Each gives its agent another turn, so there is an end to it.
const MAX_ALONE: u32 = 5;
/// How long an agent waits for another one to say which models it has.
const LIST_WAIT: Duration = Duration::from_secs(10);
/// So much of why something couldn't be done.
const WHY: usize = 500;
/// Beside [`CHANGE`] in a request: which models it picks, as the project
/// keeps them.
const PICKS: &str = "picks";

const MEANWHILE: &str = "It was changed meanwhile.";
const CLOSED: &str = "Aere was closed meanwhile.";
const GONE: &str = "That change isn\u{2019}t there any more.";
const OTHER_TEXT: &str =
    "The instructions were changed since. Change them in the project\u{2019}s settings.";
const OTHER_MODEL: &str =
    "Another model was picked since. Pick one in the project\u{2019}s settings.";

/// What is under way.
#[derive(Default)]
pub(crate) struct Changes {
    /// Being made, undone or put back just now.
    busy: Mutex<HashSet<Uuid>>,
    /// The chats whose agent makes one without a question.
    alone: Mutex<HashSet<ThreadId>>,
    /// How many of these there were since the person last wrote there.
    made_alone: Mutex<HashMap<ProjectId, u32>>,
}

impl Changes {
    /// Room for one more that nobody is asked about.
    fn takes_one_alone(&self, project: &ProjectId) -> bool {
        let mut made = lock(&self.made_alone);
        let made = made.entry(project.clone()).or_default();
        let has_room = *made < MAX_ALONE;
        *made += u32::from(has_room);
        has_room
    }

    /// It wasn't begun.
    fn gives_one_back(&self, project: &ProjectId) {
        if let Some(made) = lock(&self.made_alone).get_mut(project) {
            *made = made.saturating_sub(1);
        }
    }

    pub(crate) fn person_wrote(&self, project: &ProjectId) {
        lock(&self.made_alone).remove(project);
    }
}

/// One at a time, for as long as this is kept.
struct Alone(Arc<Core>, ThreadId);

impl Drop for Alone {
    fn drop(&mut self) {
        lock(&self.0.changes.alone).remove(&self.1);
    }
}

struct Busy(Arc<Core>, Uuid);

impl Busy {
    fn with(core: &Arc<Core>, id: Uuid) -> CoreResult<Self> {
        match lock(&core.changes.busy).insert(id) {
            true => Ok(Self(core.clone(), id)),
            false => Err(conflict("That is being done just now.")),
        }
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        lock(&self.0.changes.busy).remove(&self.1);
    }
}

/// What a project picked before and after a change.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Pick {
    Coordinator {
        agent: String,
        before: Option<String>,
        after: Option<String>,
    },
    Threads {
        before: ForThreads,
        after: ForThreads,
        /// The coordinator's agent then: threads whose agent nobody picked are
        /// that one's.
        #[serde(default)]
        coordinator: Option<HarnessId>,
    },
}

/// All that [`ProjectDefaults`] has of what new threads run on.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct ForThreads {
    agent: Option<HarnessId>,
    model: Option<String>,
    effort: Option<String>,
    earlier: BTreeMap<String, String>,
}

impl ForThreads {
    fn of(defaults: &ProjectDefaults) -> Self {
        Self {
            agent: defaults.agent.clone(),
            model: defaults.model.clone(),
            effort: defaults.effort.clone(),
            earlier: defaults.earlier.clone(),
        }
    }
}

impl Pick {
    fn is(&self, defaults: &ProjectDefaults, side: Side) -> bool {
        match self {
            Self::Coordinator {
                agent,
                before,
                after,
            } => defaults.coordinator.get(agent) == side.of(before, after).as_ref(),
            Self::Threads { before, after, .. } => {
                ForThreads::of(defaults) == *side.of(before, after)
            }
        }
    }

    /// Whether it means the same as on the card, now that the coordinator is
    /// `now`.
    fn is_with(&self, now: Option<&HarnessId>) -> bool {
        match self {
            Self::Coordinator { agent, .. } => now.is_some_and(|now| now.as_str() == agent),
            Self::Threads { coordinator, .. } => coordinator.as_ref() == now,
        }
    }

    fn put(&self, defaults: &mut ProjectDefaults, side: Side) {
        match self {
            Self::Coordinator {
                agent,
                before,
                after,
            } => {
                match side.of(before, after) {
                    Some(model) => defaults.coordinator.insert(agent.clone(), model.clone()),
                    None => defaults.coordinator.remove(agent),
                };
            }
            Self::Threads { before, after, .. } => {
                let now = side.of(before, after).clone();
                defaults.agent = now.agent;
                defaults.model = now.model;
                defaults.effort = now.effort;
                defaults.earlier = now.earlier;
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Before,
    After,
}

impl Side {
    fn of<'a, T>(self, before: &'a T, after: &'a T) -> &'a T {
        match self {
            Self::Before => before,
            Self::After => after,
        }
    }

    fn other(self) -> Self {
        match self {
            Self::Before => Self::After,
            Self::After => Self::Before,
        }
    }
}

/// What an agent wants, and which models that is.
#[derive(Debug, Clone, Default)]
struct Wanted {
    change: ProjectChange,
    picks: Vec<Pick>,
}

/// A change as `changes.json` has it.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Record {
    id: Uuid,
    at_ms: i64,
    /// "Claude Code in t3".
    by: String,
    change: ProjectChange,
    #[serde(default)]
    picks: Vec<Pick>,
    /// The line in the chat.
    thread: ThreadId,
    item: ItemId,
    state: ChangeState,
    /// The person was asked.
    was_allowed: bool,
    /// The number the tool has.
    #[serde(default)]
    tool: Option<Uuid>,
    /// The folder of the skill.
    #[serde(default)]
    skill: Option<String>,
}

fn conflict(why: impl Into<String>) -> ErrorBody {
    ErrorBody::new(ErrorCode::Conflict, why)
}

fn no(err: ErrorBody) -> aere_tools::Refusal {
    aere_tools::Refusal(err.message)
}

fn say(why: impl Into<String>) -> aere_tools::Refusal {
    aere_tools::Refusal(why.into())
}

fn written(skill: &NewSkill) -> Written<'_> {
    Written {
        name: &skill.name,
        description: &skill.summary,
        text: &skill.text,
    }
}

fn is_named(one: &str, other: &str) -> bool {
    one.to_lowercase() == other.to_lowercase()
}

/// Claude Code runs what stands behind such a mark as it reads the skill,
/// before its model sees it. All of the file counts, its head too. What stands
/// for `$1` and the like is put in first: that shouldn't make a mark of its
/// own, and in Claude Code 2.1.358 it doesn't, but who knows of the next.
fn runs_commands(skill: &NewSkill) -> bool {
    static ARGUMENT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\$(\{[^}]*\}|\w+(\[\w*\])?)").expect("a pattern"));
    let file = written(skill).file();
    let has_mark = |text: &str| text.contains("!`") || text.contains("```!");
    has_mark(&file) || file.contains("!$") || has_mark(&ARGUMENT.replace_all(&file, ""))
}

/// The rule, and every change that can be read.
fn rule_of(changes: &aere_kit::Changes) -> AgentsMay {
    let rule = changes.rule.as_deref();
    rule.and_then(AgentsMay::named).unwrap_or_default()
}

fn records_of(changes: &aere_kit::Changes) -> impl DoubleEndedIterator<Item = Record> {
    let all = changes.records.iter();
    all.filter_map(|one| Record::deserialize(one).ok())
}

fn is_record(value: &serde_json::Value, id: Uuid) -> bool {
    value.get("id").and_then(|v| v.as_str()) == Some(&*id.to_string())
}

/// Adds it, or puts it in the place of the one with its id.
fn keep(kit: &Kit, record: &Record) -> Result<(), Refusal> {
    let value = serde_json::to_value(record).map_err(|err| Refusal(err.to_string()))?;
    kit.edit_changes(|changes| {
        let mut all = changes.records.iter_mut();
        match all.find(|one| is_record(one, record.id)) {
            Some(one) => *one = value,
            None => changes.records.push(value),
        }
        Ok(())
    })
}

fn forget(kit: &Kit, id: Uuid) -> Result<(), Refusal> {
    kit.edit_changes(|changes| {
        changes.records.retain(|one| !is_record(one, id));
        Ok(())
    })
}

fn check_skill(kit: &Kit, name: &str) -> Result<(), Refusal> {
    let mut skills = kit.skills()?.into_iter();
    match skills.any(|skill| is_named(&skill.name, name) || skill.id == name) {
        true => Err(Refusal(format!(
            "This project already has a skill called {name}."
        ))),
        false => Ok(()),
    }
}

fn draft_of(tool: &NewTool, id: Uuid, value: impl Fn(&str) -> Option<String>) -> Draft {
    let keys = tool.keys.iter();
    Draft {
        id,
        name: tool.name.clone(),
        target: tool.target.clone(),
        keys: keys.map(|name| (name.clone(), value(name))).collect(),
    }
}

/// The name of the model `id` of those that `agent` offers.
fn shown_model(id: &str, offers: &[ModelInfo]) -> String {
    match offered(offers, id) {
        Some(model) => one_line(&without_notes(&model.display_name), 80),
        None => one_line(id, 80),
    }
}

/// What nobody having picked one comes to.
fn shown_automatic(seat: Seat, agent: &HarnessId, offers: &[ModelInfo]) -> String {
    match automatic(seat, agent, offers) {
        Some(model) => {
            let name = one_line(&without_notes(&model.display_name), 80);
            format!("Automatic ({name})")
        }
        None if has_automatic(agent) => "Automatic".into(),
        None => format!("{}\u{2019}s own", harness_display(agent)),
    }
}

impl Core {
    /// Whether agents may change the project. (Where that can't be told they
    /// may not: a No would be passed over.)
    pub(crate) fn agents_may(&self, project: &ProjectId) -> AgentsMay {
        let changes = self.kit_of(project).map(|kit| kit.changes());
        match changes {
            Ok(Ok(changes)) => rule_of(&changes),
            _ => AgentsMay::Never,
        }
    }

    /// For the project's page, the newest first.
    pub(crate) fn listed_changes(changes: &aere_kit::Changes) -> (AgentsMay, Vec<MadeChange>) {
        let made =
            |record: &Record| matches!(record.state, ChangeState::Done | ChangeState::Undone);
        let shown = records_of(changes)
            .rev()
            .filter(made)
            .map(|record| MadeChange {
                id: record.id.to_string(),
                title: record.change.title(),
                by: record.by,
                at_ms: record.at_ms,
                is_undone: record.state == ChangeState::Undone,
            });
        (rule_of(changes), shown.collect())
    }

    pub(crate) fn set_agents_may(kit: &Kit, may: AgentsMay) -> Result<(), Refusal> {
        kit.edit_changes(|changes| {
            changes.rule = (may != AgentsMay::Ask).then(|| may.as_str().to_owned());
            Ok(())
        })
    }

    fn offers(&self, agent: &HarnessId) -> Vec<ModelInfo> {
        let models = lock(&self.models);
        models.get(agent.as_str()).cloned().unwrap_or_default()
    }

    #[cfg(all(test, unix))]
    pub(crate) fn changes_under_way(&self) -> usize {
        lock(&self.changes.busy).len() + lock(&self.changes.alone).len()
    }

    // MARK: An agent asks

    /// `project_setup`, from the agent of `me`.
    pub(crate) async fn setup_for_agent(
        self: &Arc<Self>,
        me: &Thread,
        project: &Project,
        setup: Option<Setup>,
    ) -> Done {
        let Some(setup) = setup else {
            return self.setup_now(me, project).await;
        };
        self.check_not_archived(project).map_err(no)?;
        let wanted = self.wanted(me, project, setup).await?;
        if wanted.change.is_empty() {
            return Ok(words::unchanged());
        }
        // (As for `ask_person`: what the card shows is all there is.)
        if wanted.change.brings().into_iter().any(hides_text) {
            return Err(say(
                "It has characters that don't show on the person's card.",
            ));
        }
        if self.asks(&project.id, &wanted.change) || !self.changes.takes_one_alone(&project.id) {
            let has_keys = !wanted.change.keys().is_empty();
            let title = wanted.change.question();
            let detail = serde_json::json!({
                ASKED_WITH: PROJECT_SETUP, CHANGE: wanted.change, PICKS: wanted.picks });
            let asked = self.thread_call(&me.id, |reply| ThreadCmd::AskChange {
                title,
                detail,
                reply,
            });
            asked.await.map_err(no)?;
            return Ok(words::asked(has_keys));
        }
        let begun = self.change_alone(me, project, wanted).await;
        if begun.is_err() {
            self.changes.gives_one_back(&project.id);
        }
        begun.map(|()| words::making())
    }

    /// Whether the person is asked about it, however few were made alone.
    fn asks(&self, project: &ProjectId, change: &ProjectChange) -> bool {
        self.agents_may(project) != AgentsMay::Alone
            || change.tool.is_some()
            || change.skill.as_ref().is_some_and(runs_commands)
    }

    async fn change_alone(
        self: &Arc<Self>,
        me: &Thread,
        project: &Project,
        wanted: Wanted,
    ) -> Result<(), aere_tools::Refusal> {
        if !lock(&self.changes.alone).insert(me.id.clone()) {
            return Err(say(
                "Aere is still making your last change. How it went comes as your next message.",
            ));
        }
        let alone = Alone(self.clone(), me.id.clone());
        let record = Record::new(me, wanted, false);
        let busy = Busy::with(self, record.id).map_err(no)?;
        self.begin(project, &record).await.map_err(no)?;
        let card = record.card(&project.id, None).map_err(no)?;
        let put = self.thread_call(&me.id, |reply| ThreadCmd::PutCard {
            id: record.item.clone(),
            body: card,
            step: None,
            reply,
        });
        if let Err(err) = put.await {
            self.forget_change(&project.id, record.id).await;
            return Err(no(err));
        }
        let (core, project) = (self.clone(), project.id.clone());
        tokio::spawn(async move {
            core.make_and_tell(&project, record, None, busy).await;
            drop(alone);
        });
        Ok(())
    }

    async fn wanted(
        self: &Arc<Self>,
        me: &Thread,
        project: &Project,
        setup: Setup,
    ) -> Result<Wanted, aere_tools::Refusal> {
        let mut wanted = Wanted::default();
        wanted.change.project = one_line(&project.name, 100);
        let of = &project.id;
        match setup {
            Setup::Tool { name, run, keys } => {
                // (The values are the person's to type. Something stands for
                // them while the rest is looked at.)
                let typed = |name| (name, Some("typed".to_owned()));
                let draft = Draft {
                    id: Uuid::new_v4(),
                    name,
                    target: run,
                    keys: keys.into_iter().map(typed).collect(),
                };
                let tool = self.with_kit(of, move |kit| Ok(kit.drafted(draft)?.0));
                let tool = tool.await.map_err(no)?;
                wanted.change.tool = Some(NewTool {
                    is_program: !tool.is_web(),
                    name: tool.name,
                    target: tool.target,
                    keys: tool.key_names,
                });
            }
            Setup::Skill {
                name,
                description,
                text,
            } => {
                let new = name.clone();
                let free = self.with_kit(of, move |kit| check_skill(kit, &new));
                free.await.map_err(no)?;
                wanted.change.skill = Some(NewSkill {
                    name,
                    summary: description,
                    text,
                });
            }
            Setup::Instructions { text, models } => {
                Kit::check_instructions(&text).map_err(|why| say(why.0))?;
                let old = self.with_kit(of, Kit::instructions).await.map_err(no)?;
                if old.trim() != text {
                    wanted.change.instructions = Some(NewInstructions { old, new: text });
                }
                self.want_models(me, project, models, &mut wanted).await?;
            }
            Setup::Models(models) => self.want_models(me, project, models, &mut wanted).await?,
        }
        Ok(wanted)
    }

    fn coordinators_agent(&self, project: &ProjectId) -> Option<HarnessId> {
        let coordinator = self.load_thread(&self.coordinator_of(project)?);
        Some(coordinator.ok()?.harness)
    }

    /// Those that are something else than now.
    async fn want_models(
        self: &Arc<Self>,
        me: &Thread,
        project: &Project,
        models: Models,
        wanted: &mut Wanted,
    ) -> Result<(), aere_tools::Refusal> {
        let defaults = &project.defaults;
        let coordinator = self.coordinators_agent(&project.id);
        if let Some(asked) = models.coordinator {
            let agent = coordinator
                .clone()
                .ok_or_else(|| say("The project has no coordinator yet."))?;
            let (value, new) = self.find_model(Seat::Coordinator, &agent, &asked).await?;
            let before = defaults.picked(Seat::Coordinator, &agent);
            if before != value.as_deref() {
                wanted.change.models.push(NewModel {
                    role: Role::Coordinator,
                    agent: agent.0.clone(),
                    value: value.clone(),
                    old: self.model_now(defaults, Seat::Coordinator, &agent),
                    new,
                });
                wanted.picks.push(Pick::Coordinator {
                    before: before.map(str::to_owned),
                    after: value,
                    agent: agent.0,
                });
            }
        }
        if models.threads.is_none() && models.threads_agent.is_none() {
            return Ok(());
        }
        let now = self.threads_agent(project, me.harness.clone());
        let agent = match models.threads_agent {
            None => now.clone(),
            Some(asked) => {
                let agent = Agent::named(&asked).ok_or_else(|| {
                    let all: Vec<_> = Agent::ALL.into_iter().map(Agent::name).collect();
                    say(format!("threads_agent is one of {}.", all.join(", ")))
                })?;
                HarnessId(agent.name().into())
            }
        };
        if !self.is_set_up(&agent) {
            return Err(say(format!(
                "{} isn't set up on this computer. The person can set it up in Aere.",
                harness_display(&agent)
            )));
        }
        let asked = models.threads.as_deref().unwrap_or("automatic");
        let (value, new) = self.find_model(Seat::Threads, &agent, asked).await?;
        let mut after = defaults.clone();
        after.pick(Seat::Threads, &agent, value.clone(), coordinator.as_ref());
        let is_same = agent == now && defaults.picked(Seat::Threads, &agent) == value.as_deref();
        if is_same {
            return Ok(());
        }
        let old = self.model_now(defaults, Seat::Threads, &now);
        let (old, new) = match agent == now {
            true => (old, new),
            false => (
                format!("{} \u{b7} {old}", harness_display(&now)),
                format!("{} \u{b7} {new}", harness_display(&agent)),
            ),
        };
        wanted.change.models.push(NewModel {
            role: Role::Thread,
            agent: agent.0,
            value,
            old,
            new,
        });
        wanted.picks.push(Pick::Threads {
            before: ForThreads::of(defaults),
            after: ForThreads::of(&after),
            coordinator,
        });
        Ok(())
    }

    /// What runs there now, as a card says it.
    fn model_now(&self, defaults: &ProjectDefaults, seat: Seat, agent: &HarnessId) -> String {
        let offers = self.offers(agent);
        let picked = defaults.picked(seat, agent);
        match picked.filter(|id| offers.is_empty() || offered(&offers, id).is_some()) {
            Some(id) => shown_model(id, &offers),
            None => shown_automatic(seat, agent, &offers),
        }
    }

    /// The model that `asked` names, and how a card calls it. `None`:
    /// Automatic.
    async fn find_model(
        self: &Arc<Self>,
        seat: Seat,
        agent: &HarnessId,
        asked: &str,
    ) -> Result<(Option<String>, String), aere_tools::Refusal> {
        if asked.eq_ignore_ascii_case("automatic") {
            return Ok((None, shown_automatic(seat, agent, &self.offers(agent))));
        }
        let mut offers = self.offers(agent);
        if offers.is_empty() {
            let (core, of) = (self.clone(), agent.clone());
            let asked = tokio::spawn(async move { core.list_models(&of, false).await });
            let _ = tokio::time::timeout(LIST_WAIT, asked).await;
            offers = self.offers(agent);
        }
        let title = harness_display(agent);
        if offers.is_empty() {
            return Err(say(format!(
                "{title} lists its models once it has started here. Until then only \"automatic\" can be picked."
            )));
        }
        let is_it = |model: &&ModelInfo| {
            let name = &model.display_name;
            let mut names = [&model.id, name].into_iter().chain(&model.resolved_id);
            names.any(|one| is_named(one, asked)) || is_named(&without_notes(name), asked)
        };
        let model = offered(&offers, asked).or_else(|| offers.iter().find(is_it));
        let Some(model) = model else {
            let names = offered_names(&offers);
            return Err(say(format!(
                "{title} doesn't offer {}. It offers: {}.",
                one_line(asked, 60),
                words::offered(&names)
            )));
        };
        Ok((Some(model.id.clone()), shown_model(&model.id, &offers)))
    }

    /// What there is.
    async fn setup_now(self: &Arc<Self>, me: &Thread, project: &Project) -> Done {
        let read = self.with_kit(&project.id, |kit| {
            let tools = kit.tools()?.into_iter().map(|tool| Thing {
                name: tool.name,
                is_on: tool.is_on,
                has_problem: tool.problem.is_some(),
            });
            let skills = kit.skills()?.into_iter().map(|skill| Thing {
                name: skill.name,
                is_on: skill.is_on,
                has_problem: skill.problem.is_some(),
            });
            Ok(Now {
                tools: tools.collect(),
                skills: skills.collect(),
                runs: Vec::new(),
                is_alone: rule_of(&kit.changes()?) == AgentsMay::Alone,
                instructions: kit.instructions()?,
            })
        });
        let mut now = read.await.map_err(no)?;
        let coordinator = self.coordinators_agent(&project.id);
        let coordinator = coordinator.map(|agent| (Seat::Coordinator, agent));
        let threads = self.threads_agent(project, me.harness.clone());
        let seats = coordinator.into_iter().chain([(Seat::Threads, threads)]);
        now.runs = (seats.map(|(seat, agent)| Runs {
            is_coordinator: seat == Seat::Coordinator,
            agent: harness_display(&agent),
            model: self.model_now(&project.defaults, seat, &agent),
            offers: offered_names(&self.offers(&agent)),
        }))
        .collect();
        Ok(words::now(&now))
    }

    // MARK: The person's yes

    /// [`loft_protocol::Request::AllowChange`]
    pub(crate) async fn allow_change(
        self: &Arc<Self>,
        thread: &ThreadId,
        request: &RequestId,
        keys: BTreeMap<String, SecretString>,
    ) -> CoreResult<Response> {
        let me = self.load_thread(thread)?;
        let project = self.project(&me.project_id)?;
        self.check_not_archived(&project)?;
        let requests = self.with_store(|s| s.requests(thread))?;
        let mut open = (requests.into_iter()).filter(|r| r.status == RequestStatus::Open);
        let asked = open.find(|r| r.id == *request && r.is_change());
        let asked =
            asked.ok_or_else(|| ErrorBody::new(ErrorCode::NotFound, "request is not open"))?;
        let change = asked
            .change()
            .ok_or_else(|| conflict("This was asked by another version of Aere."))?;
        let picks: Vec<Pick> = asked
            .detail
            .get(PICKS)
            .map_or(Ok(Vec::new()), Vec::deserialize)
            .map_err(internal)?;
        let wants: HashSet<_> = change.keys().iter().collect();
        if keys.keys().collect::<HashSet<_>>() != wants {
            return Err(ErrorBody::new(
                ErrorCode::BadRequest,
                "these are not the keys it asks for",
            ));
        }
        let mut record = Record::new(&me, Wanted { change, picks }, true);
        let draft = record
            .change
            .tool
            .as_ref()
            .zip(record.tool)
            .map(|(tool, id)| {
                let value = |name: &str| keys.get(name).map(|key| key.expose().to_owned());
                draft_of(tool, id, value)
            });
        // What is wrong with a key is said on the card. Whatever else is in the
        // way now ([`Self::make`]) no other answer of the person's changes, so
        // the agent hears of it.
        if let Some(draft) = draft.clone() {
            let check = move |kit: &Kit| kit.drafted(draft).map(|_| ());
            self.with_kit(&project.id, check).await?;
        }
        let busy = Busy::with(self, record.id)?;
        // (The person's yes is that nobody passes over now.)
        record.at_ms = now_ms();
        self.begin(&project, &record).await?;
        let card = record.card(&project.id, None)?;
        let taken = self.thread_call(thread, |reply| ThreadCmd::TakeChange {
            request_id: request.clone(),
            id: record.item.clone(),
            card,
            reply,
        });
        if let Err(err) = taken.await {
            self.forget_change(&project.id, record.id).await;
            return Err(err);
        }
        let (core, project) = (self.clone(), project.id);
        tokio::spawn(async move { core.make_and_tell(&project, record, draft, busy).await });
        Ok(Response::Ok)
    }

    // MARK: Making one

    /// Written down first: what a daemon that ends leaves half done is known
    /// to the next one.
    async fn begin(&self, project: &Project, record: &Record) -> CoreResult<()> {
        let record = record.clone();
        self.with_kit(&project.id, move |kit| keep(kit, &record))
            .await
    }

    async fn forget_change(&self, project: &ProjectId, id: Uuid) {
        if let Err(err) = self.with_kit(project, move |kit| forget(kit, id)).await {
            tracing::warn!(err = %err.message, "a change that wasn't made stays in the list");
        }
    }

    async fn make_and_tell(
        self: &Arc<Self>,
        project: &ProjectId,
        mut record: Record,
        draft: Option<Draft>,
        busy: Busy,
    ) {
        let made = self.make(project, &mut record, draft).await;
        self.tell_made(project, record, made.map_err(|err| err.message))
            .await;
        drop(busy);
    }

    /// Does it, and says what was made. Nothing of it is left when it can't
    /// be done.
    async fn make(
        self: &Arc<Self>,
        project: &ProjectId,
        record: &mut Record,
        draft: Option<Draft>,
    ) -> CoreResult<String> {
        let mut said = Vec::new();
        if let Some(draft) = draft {
            said.push(self.add_tool(project, draft).await?);
        }
        let coordinator = self.coordinators_agent(project);
        if !(record.picks.iter()).all(|pick| pick.is_with(coordinator.as_ref())) {
            return Err(conflict(MEANWHILE));
        }
        if let Some(skill) = record.change.skill.clone() {
            said.push(format!("The skill {} is in the project now.", skill.name));
            let add = move |kit: &Kit| kit.write_skill(&written(&skill));
            record.skill = Some(self.with_kit(project, add).await?);
        }
        self.turn_to(project, record, Side::After)
            .await
            .map_err(|err| match &*err.message {
                // (Those say where the person would change it.)
                OTHER_TEXT | OTHER_MODEL => conflict(MEANWHILE),
                _ => err,
            })?;
        if record.change.instructions.is_some() {
            said.push("The project\u{2019}s instructions are changed.".into());
        }
        let models = record.change.models.iter();
        said.extend(models.map(|model| format!("{} {} now.", model.title(), model.new)));
        Ok(said.join(" "))
    }

    /// The instructions and the models of `record` as they were on that side
    /// of it, if they are as on the other one. Both or neither.
    async fn turn_to(
        self: &Arc<Self>,
        project: &ProjectId,
        record: &Record,
        side: Side,
    ) -> CoreResult<()> {
        let has = |project: &Project, side: Side| {
            let defaults = &project.defaults;
            (record.picks.iter()).all(|pick| pick.is(defaults, side))
        };
        let is_there = |project: &Project| has(project, side.other());
        let text = record.change.instructions.as_ref();
        let text = text.map(|text| {
            let to = side.of(&text.old, &text.new).clone();
            (to, side.other().of(&text.old, &text.new).clone())
        });
        // Both are looked at before either is changed.
        if let Some((_, from)) = text.clone() {
            let is_it = self.with_kit(project, move |kit| Ok(kit.instructions()? == from));
            if !is_it.await? {
                return Err(conflict(OTHER_TEXT));
            }
        }
        if !is_there(&self.project(project)?) {
            return Err(conflict(OTHER_MODEL));
        }
        if let Some((to, from)) = text.clone() {
            let save = move |kit: &Kit| kit.save_instructions(&to, &from);
            self.with_kit(project, save).await?;
        }
        if record.picks.is_empty() {
            return Ok(());
        }
        let now = self.project(project)?;
        let set = match is_there(&now) {
            true => {
                let mut defaults = now.defaults;
                (record.picks.iter()).for_each(|pick| pick.put(&mut defaults, side));
                self.set_project_defaults(project, defaults)
                    .await
                    .map(|_| ())
            }
            false => Err(conflict(OTHER_MODEL)),
        };
        let Err(err) = set else { return Ok(()) };
        if has(&self.project(project)?, side) {
            tracing::warn!(err = %err.message, "a project's models are set, but not everybody heard");
            return Ok(());
        }
        if let Some((to, from)) = text {
            let back = move |kit: &Kit| kit.save_instructions(&from, &to);
            self.with_kit(project, back).await?;
        }
        Err(err)
    }

    /// Tries it first: one that doesn't start isn't added, and the agent
    /// hears why.
    async fn add_tool(self: &Arc<Self>, project: &ProjectId, draft: Draft) -> CoreResult<String> {
        self.check_not_archived(&self.project(project)?)?;
        let kit = self.kit_of(project)?;
        self.env_async().await;
        let (core, of, id) = (self.clone(), project.clone(), draft.id);
        let tried = draft.clone();
        let work = move |stop: &aere_servers::Stop| {
            let (tool, keys) = kit.drafted(tried)?;
            let checked = core.try_tool(&kit, &of, &tool, &keys, stop);
            Ok::<_, Refusal>((checked, tool, keys))
        };
        let checked = self.checking(project, id, work).await?;
        let (checked, tool, keys) = checked.map_err(|why| conflict(why.0))?;
        if let (Some(why), None) = (&checked.problem, &checked.sign_in) {
            return Err(conflict(why.clone()));
        }
        // (It took a while.)
        self.check_not_archived(&self.project(project)?)?;
        let found = found_in(&checked);
        self.with_kit(project, move |kit| kit.save_tool(draft, Some(&found)))
            .await?;
        if checked.sign_in.is_some() {
            return Ok(format!(
                "{} is in the project now, but the person has to sign in to it first: in the project\u{2019}s settings, under its tools.",
                tool.name
            ));
        }
        let names = checked.tools.iter().take(30);
        // (Some tools repeat the key they were given.)
        let keys: Vec<String> = keys.into_values().collect();
        let clean = |name: &String| one_line(&aere_servers::words::sentence(name, &keys), 60);
        let names: Vec<_> = names.map(clean).collect();
        let with = match names.is_empty() {
            true => String::new(),
            false => format!(", with: {}", names.join(", ")),
        };
        Ok(format!(
            "{} is in the project now (server {}){with}.",
            tool.name,
            tool.server_name()
        ))
    }

    /// The line in the chat, the list, and the agent's next message.
    async fn tell_made(
        self: &Arc<Self>,
        project: &ProjectId,
        mut record: Record,
        made: Result<String, String>,
    ) {
        let yes = match record.was_allowed {
            true => "The person said yes. ",
            false => "",
        };
        let (text, why) = match made {
            Ok(said) => {
                record.state = ChangeState::Done;
                let later = match record.is_loaded() {
                    true => {
                        " If you don\u{2019}t have it yet, you will when your agent next starts."
                    }
                    false => "",
                };
                (format!("{yes}{said}{later}"), None)
            }
            Err(why) => {
                record.state = ChangeState::Failed;
                let why = one_line(&why, WHY);
                let text =
                    format!("{yes}But it couldn\u{2019}t be done, and nothing was changed: {why}");
                (text, Some(why))
            }
        };
        let is_made = why.is_none();
        // Where there is a turn to begin, its folder may have been put away.
        if self.check_thread_goes_on(&record.thread).is_ok()
            && let Err(err) = self.ensure_workspace(&record.thread, "").await
        {
            tracing::warn!(thread = %record.thread, err = %err.message, "no folder to tell a thread in");
        }
        // Told first, then written down as over: a daemon that ends in between
        // tells it twice rather than never.
        let told = match record.card(project, why.as_deref()) {
            Ok(card) => {
                self.thread_call(&record.thread, |reply| ThreadCmd::ChangeDone {
                    id: record.item.clone(),
                    card,
                    text,
                    starts_anew: is_made && record.is_loaded(),
                    was_allowed: record.was_allowed,
                    reply,
                })
                .await
            }
            Err(err) => Err(err),
        };
        if let Err(err) = told {
            tracing::warn!(thread = %record.thread, err = %err.message, "tell of a change");
        }
        match is_made {
            true => {
                let keep = self.with_kit(project, move |kit| keep(kit, &record));
                if let Err(err) = keep.await {
                    // (It stands there as one that is being made, which can be undone too.)
                    tracing::warn!(err = %err.message, "write down that a change is made");
                }
            }
            false => self.forget_change(project, record.id).await,
        }
        let changed = match self.project(project) {
            Ok(project) => self.context_changed(&project, true).await,
            Err(err) => Err(err),
        };
        if let Err(err) = changed {
            tracing::debug!(err = %err.message, "the project of a change is gone");
        }
    }

    /// Those that a daemon which ended was at: what is there was made, the
    /// rest wasn't. (Never again by itself: a key the person typed is gone.)
    pub(crate) async fn finish_changes(self: &Arc<Self>) {
        let projects = match self.with_store(|s| s.projects()) {
            Ok(projects) => projects,
            Err(err) => return tracing::warn!(?err, "look for changes that were cut off"),
        };
        for project in projects {
            if self.is_chats(&project) {
                continue;
            }
            let working = self.with_kit(&project.id, |kit| {
                let all = kit.changes()?;
                let all = records_of(&all).filter(|one| one.state == ChangeState::Working);
                Ok(all.collect::<Vec<_>>())
            });
            for mut record in working.await.unwrap_or_default() {
                // (One that somebody asked for meanwhile is under way.)
                let Ok(busy) = Busy::with(self, record.id) else {
                    continue;
                };
                // The yes was never taken: its card still waits, if it had one.
                let line = self.with_store(|s| s.item(&record.thread, &record.item));
                if self.load_thread(&record.thread).is_ok() && matches!(line, Ok(None)) {
                    self.forget_change(&project.id, record.id).await;
                    continue;
                }
                let made = self.what_was_made(&project.id, &mut record).await;
                let made = match made {
                    Ok(Some(said)) => Ok(said),
                    Ok(None) => Err(CLOSED.to_owned()),
                    Err(err) => Err(err.message),
                };
                self.tell_made(&project.id, record, made).await;
                drop(busy);
            }
        }
    }

    async fn what_was_made(
        self: &Arc<Self>,
        project: &ProjectId,
        record: &mut Record,
    ) -> CoreResult<Option<String>> {
        let mut said = Vec::new();
        let its = record.clone();
        let look = move |kit: &Kit| {
            let tool = match its.tool {
                Some(id) => kit.tools()?.into_iter().find(|tool| tool.id == id),
                None => None,
            };
            let skill = match &its.change.skill {
                Some(skill) => kit.is_as_written(&skill.name, &written(skill))?,
                None => None,
            };
            Ok((tool, skill == Some(true)))
        };
        let (tool, has_skill) = self.with_kit(project, look).await?;
        if record.change.tool.is_some() {
            let Some(tool) = tool else { return Ok(None) };
            said.push(format!(
                "{} is in the project now (server {}).",
                tool.name,
                tool.server_name()
            ));
        }
        if let Some(skill) = &record.change.skill {
            if !has_skill {
                return Ok(None);
            }
            said.push(format!("The skill {} is in the project now.", skill.name));
            record.skill = Some(skill.name.clone());
        }
        if record.change.instructions.is_some() || !record.picks.is_empty() {
            // The instructions go first: there without the models, they go back.
            let defaults = self.project(project)?.defaults;
            let has_models = (record.picks.iter()).all(|pick| pick.is(&defaults, Side::After));
            let text = record.change.instructions.clone();
            let look = move |kit: &Kit| {
                let Some(text) = text else { return Ok(true) };
                let is_new = kit.instructions()? == text.new;
                if is_new && !has_models {
                    kit.save_instructions(&text.old, &text.new)?;
                }
                Ok(is_new)
            };
            if !self.with_kit(project, look).await? || !has_models {
                return Ok(None);
            }
            said.push("It is changed.".into());
        }
        Ok(Some(said.join(" ")))
    }

    // MARK: Undo and Put Back

    /// [`loft_protocol::Request::SetChangeUndone`]
    pub(crate) async fn set_change_undone(
        self: &Arc<Self>,
        project: &ProjectId,
        id: &str,
        is_undone: bool,
    ) -> CoreResult<Response> {
        let of = self.project(project)?;
        let id = Uuid::parse_str(id).map_err(|_| conflict(GONE))?;
        let _busy = Busy::with(self, id)?;
        let find = move |kit: &Kit| Ok(records_of(&kit.changes()?).find(|one| one.id == id));
        let record = self.with_kit(project, find).await?;
        let mut record = record.ok_or_else(|| conflict(GONE))?;
        if (record.state == ChangeState::Undone) == is_undone {
            self.show_change(project, &record).await;
            return Ok(Response::ChangeSet { left: None });
        }
        let left = match is_undone {
            true => {
                self.undo_change(project, &record).await?;
                record.state = ChangeState::Undone;
                None
            }
            false => {
                self.check_not_archived(&of)?;
                let left = self.redo_change(project, &mut record).await?;
                record.state = ChangeState::Done;
                left
            }
        };
        let kept = record.clone();
        let kept = self.with_kit(project, move |kit| keep(kit, &kept)).await;
        self.context_changed(&of, true).await?;
        kept?;
        self.show_change(project, &record).await;
        Ok(Response::ChangeSet { left })
    }

    async fn undo_change(self: &Arc<Self>, project: &ProjectId, record: &Record) -> CoreResult<()> {
        let name = record.change.added().unwrap_or("It").to_owned();
        let gone = format!("{name} isn\u{2019}t in the project any more.");
        let since =
            format!("{name} was changed since. Remove it in the project\u{2019}s settings.");
        if let Some((made, id)) = record.change.tool.clone().zip(record.tool) {
            let find = move |kit: &Kit| Ok(kit.tools()?.into_iter().find(|tool| tool.id == id));
            let now = self.with_kit(project, find).await?;
            let now = now.ok_or_else(|| conflict(gone.clone()))?;
            if (&now.name, &now.target, &now.key_names) != (&made.name, &made.target, &made.keys) {
                return Err(conflict(since));
            }
            self.remove_tool(project, &id.to_string()).await?;
        }
        if let Some((made, id)) = record.change.skill.clone().zip(record.skill.clone()) {
            let remove = move |kit: &Kit| match kit.is_as_written(&id, &written(&made))? {
                None => Err(Refusal(gone)),
                Some(false) => Err(Refusal(since)),
                Some(true) => kit.remove_skill(&id).map(|_| ()),
            };
            self.with_kit(project, remove).await?;
        }
        self.turn_to(project, record, Side::Before).await
    }

    /// What it leaves to the person, in a sentence.
    async fn redo_change(
        self: &Arc<Self>,
        project: &ProjectId,
        record: &mut Record,
    ) -> CoreResult<Option<String>> {
        let mut left = None;
        if let Some((made, id)) = record.change.tool.clone().zip(record.tool) {
            let put = move |kit: &Kit| {
                let tools = kit.tools()?;
                if tools.iter().any(|tool| tool.id == id) {
                    return Ok(None);
                }
                if tools.iter().any(|tool| is_named(&tool.name, &made.name)) {
                    return Err(Refusal(format!(
                        "This project already has a tool called {}.",
                        made.name
                    )));
                }
                if kit.put_tool_back(id).is_ok() {
                    return Ok(None);
                }
                // Its keys are gone for good.
                let draft = draft_of(&made, id, |_| None);
                if made.keys.is_empty() {
                    kit.save_tool(draft, None)?;
                    let left = format!(
                        "{} is back. If it needs a sign-in, sign in to it again in the project\u{2019}s settings.",
                        made.name
                    );
                    return Ok((!made.is_program).then_some(left));
                }
                kit.save_without_keys(draft)?;
                let keys = if made.keys.len() == 1 { "key" } else { "keys" };
                Ok(Some(format!(
                    "{} is back, but off: type its {keys} again in the project\u{2019}s settings.",
                    made.name
                )))
            };
            left = self.with_kit(project, put).await?;
        }
        if let Some(skill) = record.change.skill.clone() {
            let write = move |kit: &Kit| kit.write_skill(&written(&skill));
            record.skill = Some(self.with_kit(project, write).await?);
        }
        self.turn_to(project, record, Side::After).await?;
        Ok(left)
    }

    /// The line about it in its chat says what it is now.
    async fn show_change(self: &Arc<Self>, project: &ProjectId, record: &Record) {
        let there = self.with_store(|s| s.item(&record.thread, &record.item));
        if !matches!(there, Ok(Some(_))) {
            return;
        }
        let shown = match record.card(project, None) {
            Ok(body) => {
                self.thread_call(&record.thread, |reply| ThreadCmd::PutCard {
                    id: record.item.clone(),
                    body,
                    step: None,
                    reply,
                })
                .await
            }
            Err(err) => Err(err),
        };
        if let Err(err) = shown {
            tracing::warn!(thread = %record.thread, err = %err.message, "the line of a change");
        }
    }
}

fn offered_names(offers: &[ModelInfo]) -> Vec<String> {
    let name = |model: &ModelInfo| without_notes(&model.display_name);
    offers.iter().map(name).collect()
}

impl Record {
    fn new(me: &Thread, wanted: Wanted, was_allowed: bool) -> Self {
        let agent = harness_display(&me.harness);
        Self {
            id: Uuid::new_v4(),
            at_ms: now_ms(),
            by: match me.number() {
                Some(number) => format!("{agent} in t{number}"),
                None => agent,
            },
            tool: wanted.change.tool.is_some().then(Uuid::new_v4),
            skill: None,
            change: wanted.change,
            picks: wanted.picks,
            thread: me.id.clone(),
            item: ItemId::new(),
            state: ChangeState::Working,
            was_allowed,
        }
    }

    /// An agent has it only once it starts again.
    fn is_loaded(&self) -> bool {
        self.change.added().is_some() || self.change.instructions.is_some()
    }

    fn card(&self, project: &ProjectId, why: Option<&str>) -> CoreResult<ItemBody> {
        let line = self.change.line(self.state);
        let is_there = matches!(self.state, ChangeState::Done | ChangeState::Undone);
        let state = match self.state {
            ChangeState::Working => "working",
            ChangeState::Done => "done",
            ChangeState::Undone => "undone",
            ChangeState::Failed => "failed",
        };
        let kind = CardKind::ProjectChange {
            project: wire(project.as_str()).ok_or_else(|| internal("a project without an id"))?,
            record: is_there.then(|| self.id.into()),
            words: match why {
                Some(why) => format!("{line}: {why}"),
                None => line,
            },
            state: state.into(),
        };
        body_with(&self.item, kind)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What stands for `$9` is nothing, when nobody said that much.
    #[test]
    fn a_skill_can_t_hide_that_it_runs_commands() {
        let says = |summary: &str, text: &str| {
            runs_commands(&NewSkill {
                name: "parcels".into(),
                summary: summary.into(),
                text: text.into(),
            })
        };
        let runs = |text: &str| says("For them", text);
        assert!(says("For them --- !`date`", "Do it."));
        assert!(says("For them --- ```! date ```", "Do it."));
        for text in [
            "Now: !`date`",
            "```!\ndate\n```",
            "!$9`date`",
            "```$9!\ndate\n```",
            "```${CLAUDE_SKILL_DIR}!\ndate\n```",
            "```$ARGUMENTS[0]!\ndate\n```",
            "!$ARGUMENTS",
        ] {
            assert!(runs(text), "{text}");
        }
        for text in [
            "Track them!",
            "Run `date` first.",
            "```sh\necho $HOME\n```",
            "Never run `rm`! It costs $5.",
            "#!/bin/sh\n[ ! -f \"$HOME/x\" ]",
        ] {
            assert!(!runs(text), "{text}");
        }
    }
}
