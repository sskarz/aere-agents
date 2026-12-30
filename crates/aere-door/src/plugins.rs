//! What each agent here has for all of its chats, for the phone that shows and changes it: the rows of Settings ▸ Plugins & Skills, in
//! their words. Nothing is added from there. And what of it a project's chats have.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use aere_wire::{
    KitDrawing, KitGroup, KitPicture, PluginChange, PluginItem, Plugins, ProjectSettings, Removal,
    SmallPicture,
};
use loft_protocol::agent_rows::{self, AGENTS, Act, Group, Items, One, Picture, RowChange};
use loft_protocol::{
    AgentHas, AgentItem, AgentPhase, AgentRead, ErrorCode, ExtraKind, HarnessId, LeftOutBy,
    ProjectId,
};
use sha2::{Digest as _, Sha256};

use crate::engine::Engine;
use crate::jobs::{CANT_DO, Problem};
use crate::text::{agent_name, one_line};

const MAX_LINE: usize = 160;
const MAX_VERSION: usize = 100;
/// A picture that can't be had is asked for again after this, once somebody sees it.
const AGAIN: Duration = Duration::from_secs(60);
/// So many pictures are got for one phone at once.
const AT_ONCE: usize = 4;

pub(crate) fn known(agent: &str) -> Option<HarnessId> {
    let is_one = AGENTS.contains(&agent);
    is_one.then(|| HarnessId(agent.to_owned()))
}

fn short(text: &[u8]) -> String {
    let sum = Sha256::digest(text);
    sum[..12].iter().map(|byte| format!("{byte:02x}")).collect()
}

/// What a phone knows a row by. (Some go by where they are on this machine, which is nobody else's business.)
fn id_of(item: &AgentItem) -> String {
    short(&serde_json::to_vec(item).unwrap_or_default())
}

// Pictures

/// Where the pictures are that phones were told of, by what they know them as. (Some are files here.)
#[derive(Clone, Default)]
pub(crate) struct Logos(Arc<Mutex<HashMap<String, Logo>>>);

#[derive(Clone)]
pub(crate) struct Logo {
    /// The project whose plugin has it. `None`: a marketplace.
    pub project: Option<ProjectId>,
    pub at: String,
}

impl Logos {
    fn all(&self) -> MutexGuard<'_, HashMap<String, Logo>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn get(&self, key: &str) -> Option<Logo> {
        self.all().get(key).cloned()
    }

    pub fn clear(&self) {
        self.all().clear();
    }

    /// For the first letter of a plugin that has none.
    pub fn logo(&self, project: Option<&ProjectId>, at: Option<&str>) -> KitPicture {
        let key = at.map(|at| {
            // (Two projects are asked each for its own.)
            let of = project.map(|project| project.as_str()).unwrap_or_default();
            let key = short(format!("{of}\n{at}").as_bytes());
            let logo = || Logo {
                project: project.cloned(),
                at: at.to_owned(),
            };
            self.all().entry(key.clone()).or_insert_with(logo);
            key
        });
        KitPicture {
            key,
            drawing: KitDrawing::Letter,
        }
    }

    fn picture(&self, picture: &Picture) -> KitPicture {
        match picture {
            Picture::Logo(at) => self.logo(None, at.as_deref()),
            Picture::Skill => KitDrawing::Skill.into(),
            Picture::Command => KitDrawing::Command.into(),
            Picture::Helper => KitDrawing::Helper.into(),
            Picture::Plug | Picture::Instructions => KitDrawing::Plug.into(),
        }
    }
}

/// The pictures that one phone was told, or is about to be.
#[derive(Default)]
pub(crate) struct Told {
    all: HashMap<String, Option<Instant>>,
    waiting: VecDeque<String>,
    /// How many are on their way.
    going: usize,
}

impl Told {
    /// It is shown these: the ones it hasn't are got.
    pub fn sees<'a>(&mut self, pictures: impl Iterator<Item = &'a KitPicture>, now: Instant) {
        for key in pictures.filter_map(|picture| picture.key.as_ref()) {
            let is_due = match self.all.get(key) {
                None => true,
                Some(None) => false,
                Some(Some(missing)) => now.duration_since(*missing) >= AGAIN,
            };
            if is_due {
                self.all.insert(key.clone(), None);
                self.waiting.push_back(key.clone());
            }
        }
    }

    /// The ones to get now.
    pub fn next(&mut self) -> Vec<String> {
        let next = AT_ONCE.saturating_sub(self.going).min(self.waiting.len());
        self.going += next;
        self.waiting.drain(..next).collect()
    }

    pub fn came(&mut self, key: &str, is_there: bool, now: Instant) {
        self.going = self.going.saturating_sub(1);
        if !is_there {
            self.all.insert(key.to_owned(), Some(now));
        }
    }
}

pub(crate) fn pictures(settings: &ProjectSettings) -> impl Iterator<Item = &KitPicture> {
    let parts = settings.parts.iter().flatten();
    let parts = parts.filter_map(|part| part.picture.as_ref());
    let items = settings.agent_items.iter().flatten();
    parts.chain(items.map(|item| &item.picture))
}

// Showing them

pub(crate) fn rows(has: &AgentHas, logos: &Logos) -> Plugins {
    let mut shown = Plugins {
        agent: has.agent.0.clone(),
        is_loading: None,
        problem: None,
        items: Vec::new(),
    };
    let name = || agent_name(has.agent.as_str());
    match &has.phase {
        AgentPhase::Idle | AgentPhase::Loading => shown.is_loading = Some(true),
        AgentPhase::Missing => {
            shown.problem = Some(format!("{} isn\u{2019}t on that machine.", name()));
        }
        AgentPhase::Off => shown.problem = Some(format!("{} is off on that machine.", name())),
        AgentPhase::Failed { why } => {
            shown.problem = Some(match is_harmless(why) {
                true => one_line(why, 300),
                false => format!("{} can\u{2019}t be read on that machine.", name()),
            });
        }
        AgentPhase::Ready => {
            let all = listed(has).take(Plugins::MAX);
            shown.items = all
                .map(|(group, one)| row(has, group, one, logos))
                .collect();
        }
    }
    shown
}

/// As the page here has them, but for the agent's instructions.
fn listed(has: &AgentHas) -> impl Iterator<Item = (KitGroup, One<'_>)> {
    let of = |group: KitGroup| move |one| (group, one);
    let plugins = agent_rows::plugins(has)
        .into_iter()
        .map(of(KitGroup::Plugin));
    let skills = agent_rows::skills(has).into_iter().map(of(KitGroup::Skill));
    let helpers = agent_rows::extras(has, ExtraKind::Helper).map(of(KitGroup::Helper));
    plugins.chain(skills).chain(helpers)
}

fn row(has: &AgentHas, group: KitGroup, one: One<'_>, logos: &Logos) -> PluginItem {
    let look = one.look(has);
    let yes = |is: bool| is.then_some(true);
    let newer = match one {
        One::Plugin(plugin) => plugin.update.as_ref(),
        _ => None,
    };
    let removal = one.can_remove().then(|| Removal {
        is_to_trash: one.files().is_some(),
        others: look
            .others
            .iter()
            .map(|id| agent_name(id.as_str()))
            .collect(),
    });
    // (The line of a server that failed is what it said.)
    let line = match one {
        One::Server(_) if look.is_bad && !is_harmless(&look.line) => "Couldn\u{2019}t connect",
        _ => &look.line,
    };
    PluginItem {
        id: id_of(&one.item()),
        group,
        name: one_line(&look.name, MAX_LINE),
        line: one_line(line, MAX_LINE),
        picture: logos.picture(&look.picture),
        is_on: look.is_on,
        is_problem: yes(look.is_bad),
        is_busy: yes(look.is_busy),
        newer: newer.map(|newer| one_line(newer, MAX_VERSION)),
        needs_sign_in: yes(look.act == Some(Act::SignIn)),
        removal,
    }
}

// Changing one

/// What became of a change.
pub(crate) enum Changed {
    /// `None`: it is done.
    Said(Problem),
    /// The phone was taken out before it was begun.
    NotBegun,
}

pub(crate) async fn change(
    engine: &dyn Engine,
    agent: &HarnessId,
    id: &str,
    change: PluginChange,
    is_over: Arc<AtomicBool>,
) -> Changed {
    // (Aere here was started again since the phone read it.)
    let has = engine.agent(agent.clone(), AgentRead::Once).await;
    let Ok(has) = has else {
        return Changed::Said(Some(CANT_DO.into()));
    };
    let item = listed(&has)
        .map(|(_, one)| (one.item(), one.look(&has).name))
        .find(|(item, _)| id_of(item) == id);
    let Some((item, called)) = item else {
        let name = agent_name(agent.as_str());
        return Changed::Said(match (change, &has.phase) {
            // (Removed already is what was asked.)
            (PluginChange::Remove {}, AgentPhase::Ready) => None,
            (_, AgentPhase::Idle | AgentPhase::Loading) => {
                Some(format!("{name} is being read on that machine. Try again."))
            }
            _ => Some(format!("{name} doesn\u{2019}t have that any more.")),
        });
    };
    let change = match change {
        PluginChange::Turn { on } => RowChange::Turn(on),
        PluginChange::Update { to, knows } => {
            // (The phone was told a version on one line.)
            let has = listed(&has).find_map(|(_, one)| match one {
                One::Plugin(plugin) if one.item() == item => plugin.update.clone(),
                _ => None,
            });
            let to = has
                .filter(|has| one_line(has, MAX_VERSION) == to)
                .unwrap_or(to);
            RowChange::Update { to, knows }
        }
        PluginChange::Remove {} => RowChange::Remove,
    };
    let done = engine.change_agent(agent.clone(), item, change, is_over);
    Changed::Said(match done.await {
        Err(why) if why.code == ErrorCode::Stopped => return Changed::NotBegun,
        Ok(None) => None,
        Ok(Some(more)) => Some(PluginChange::asks(&more)),
        Err(why) => {
            let why = crate::setup::said(&why);
            let name = agent_name(agent.as_str());
            // (Its own name says nothing new.)
            let is_harmless = is_harmless(&why.replace(&called, ""));
            Some(match is_harmless {
                true => why,
                false => format!("{name} couldn\u{2019}t do that. Look on that machine."),
            })
        }
    })
}

/// What an agent's program said goes to a phone only if nothing in it looks like a path, an address or a key.
fn is_harmless(said: &str) -> bool {
    let is_word = |word: &str| {
        let is_end = |character: char| character.is_ascii_punctuation() || character == '\u{2026}';
        let inside = word.trim_matches(is_end);
        let count = inside.chars().count();
        let has_digit = inside.contains(|character: char| character.is_ascii_digit());
        // (Aere\u{2019}s own are "OpenCode" and "MCP".)
        let is_mixed = inside.contains(char::is_lowercase)
            && inside.chars().skip(1).any(char::is_uppercase)
            && count > 8;
        // (An address, a path, a name or a key.)
        let is_odd = word.contains(['/', '\\', '@', '=', '$', '~', '_', '%'])
            || inside.contains(['.', ':'])
            || inside.matches('-').count() > 1;
        !(count > 18 || is_odd || is_mixed || has_digit && count > 4)
    };
    said.split_whitespace().all(is_word)
}

/// A change of one agent's things that a phone asked for.
pub(crate) struct Asked {
    pub device: String,
    /// Its press.
    pub id: String,
    pub item: String,
    pub change: PluginChange,
}

/// The changes of each agent's, in the order they came. Nothing else waits for them.
#[derive(Default)]
pub(crate) struct Turns(BTreeMap<HarnessId, Turn>);

#[derive(Default)]
struct Turn {
    going: Option<Going>,
    waiting: VecDeque<Asked>,
}

/// The press that is being done.
struct Going {
    device: String,
    id: String,
    is_over: Arc<AtomicBool>,
}

impl Turns {
    pub fn push(&mut self, agent: HarnessId, asked: Asked) {
        self.0.entry(agent).or_default().waiting.push_back(asked);
    }

    /// Those that can begin.
    pub fn next(&mut self) -> Vec<(HarnessId, Asked, Arc<AtomicBool>)> {
        let mut next = Vec::new();
        for (agent, turn) in &mut self.0 {
            if turn.going.is_none()
                && let Some(asked) = turn.waiting.pop_front()
            {
                let is_over = Arc::<AtomicBool>::default();
                turn.going = Some(Going {
                    device: asked.device.clone(),
                    id: asked.id.clone(),
                    is_over: is_over.clone(),
                });
                next.push((agent.clone(), asked, is_over));
            }
        }
        next
    }

    pub fn is_done(&mut self, device: &str, id: &str) {
        for turn in self.0.values_mut() {
            turn.going
                .take_if(|going| going.device == device && going.id == id);
        }
    }

    /// What wasn't begun is dropped, here and at the engine: that device's, or everybody's.
    pub fn drop_waiting(&mut self, of: Option<&str>) -> Vec<Asked> {
        let all = self.0.values_mut();
        all.flat_map(|turn| {
            let is_its = |asked: &Asked| of.is_none_or(|device| asked.device == device);
            let going = turn.going.iter();
            for going in going.filter(|going| of.is_none_or(|device| going.device == device)) {
                going.is_over.store(true, Ordering::SeqCst);
            }
            let waiting = std::mem::take(&mut turn.waiting);
            let (dropped, kept): (Vec<_>, Vec<_>) = waiting.into_iter().partition(is_its);
            turn.waiting = kept.into();
            dropped
        })
        .collect()
    }
}

/// What is known of the agents that phones have open.
#[derive(Default)]
pub(crate) struct Followed(BTreeMap<String, Follow>);

#[derive(Default)]
struct Follow {
    now: Option<Plugins>,
    /// It is being asked for.
    is_out: bool,
    /// It has to be asked for once more: what comes may be from before.
    again: Option<AgentRead>,
}

impl Followed {
    /// Only those that somebody follows.
    pub fn only(&mut self, agents: &HashSet<String>) {
        self.0
            .retain(|agent, one| one.is_out || agents.contains(agent));
    }

    /// Whether to ask for it now.
    pub fn look(&mut self, agent: &str, read: AgentRead) -> bool {
        let one = self.0.entry(agent.to_owned()).or_default();
        if one.is_out {
            let is_more = one.again != Some(AgentRead::Again);
            one.again = is_more.then_some(read).or(one.again);
            return false;
        }
        one.is_out = true;
        true
    }

    /// It came. `Some`: ask for it once more.
    pub fn came(&mut self, agent: &str, now: Option<Plugins>) -> Option<AgentRead> {
        let one = self.0.get_mut(agent)?;
        one.is_out = false;
        one.now = now.or(one.now.take());
        one.again.take()
    }

    /// As it is after a change.
    pub fn put(&mut self, agent: &str, now: Plugins) {
        if let Some(one) = self.0.get_mut(agent) {
            one.now = Some(now);
            if one.is_out {
                one.again.get_or_insert(AgentRead::No);
            }
        }
    }

    pub fn of(&self, agent: &str) -> Option<&Plugins> {
        self.0.get(agent)?.now.as_ref()
    }
}

// In a project

/// "From your agents".
pub(crate) fn items(all: &Items, off: &LeftOutBy, logos: &Logos) -> Vec<aere_wire::AgentItem> {
    let names = |of: &mut dyn Iterator<Item = &HarnessId>| -> Vec<String> {
        of.map(|agent| agent.0.clone()).collect()
    };
    let of = |item: &agent_rows::Item| {
        let (kind, group) = match item.group {
            Group::Plugin => (PLUGIN, KitGroup::Plugin),
            Group::Skill => (SKILL, KitGroup::Skill),
        };
        aere_wire::AgentItem {
            id: format!("{kind}/{}", item.name.to_lowercase()),
            group,
            name: one_line(&item.name, MAX_LINE),
            picture: logos.picture(&item.picture),
            agents: names(&mut item.agents()),
            without: names(&mut item.without(off).map(|owner| &owner.agent)),
            is_on: item.can_turn().then(|| item.is_on(off)),
        }
    };
    all.all.iter().take(Plugins::MAX).map(of).collect()
}

const PLUGIN: &str = "plugin";
const SKILL: &str = "skill";

/// Its group and its name, as [`items`] has them.
pub(crate) fn item_of(id: &str) -> Option<(Group, String)> {
    let (kind, name) = id.split_once('/')?;
    let group = match kind {
        PLUGIN => Group::Plugin,
        SKILL => Group::Skill,
        _ => return None,
    };
    Some((group, name.to_owned()))
}

/// A picture on its way to a phone.
pub(crate) type Pictured = (String, Option<SmallPicture>);
