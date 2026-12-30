// Changed for Aere Agents: new here.
//! What each agent has for all of its chats: plugins, MCP servers, skills
//! and the rest (`loft_harness::plugins`), and every change that the person
//! makes there.
//!
//! - Nothing is read before the person looks at it, and nothing is changed
//!   but by their press. No agent can ask for any of it.
//! - A switch moves at once, and goes back when its agent says no. An
//!   agent's changes run one after another, and none while it is read: two
//!   of its commands at once could write the same file. Nothing waits for
//!   how its servers are, which starts them, nor for a sign-in, which takes
//!   as long as the person does.
//! - What a plugin does by itself is on its page before it can be added
//!   ([`page`]).

mod adding;
mod afar;
mod changes;
mod files;
mod packages;
mod page;

use crate::project_servers::{aside, refused};
use crate::project_shared::Agent;
use crate::trash::{self, Trashed};
use crate::{Core, CoreResult, OUR_SERVER, lock};
use aere_kit::{ByAgent, Fetched, Keys, Market, Offer, Refusal};
use aere_market::{Listing, Look, catalog, words};
use aere_servers::words as server_words;
use files::Skill;
use loft_harness::own::{OwnServer, Runs};
use loft_harness::plugins::{
    Pick, Places, Plugins, SaidOf, Setup, SkillAt, Thing, is_older, name_of,
};
use loft_protocol::{
    AgentBusy, AgentChange, AgentChanged, AgentExtra, AgentHas, AgentItem, AgentPhase, AgentRead,
    AgentServer, AgentSkill, ErrorBody, ErrorCode, Event, ExtraKind, HarnessId, LeftOut, ProjectId,
    Response, ServerFrom, ServerState,
};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The order in which they are shown.
const AGENTS: [&str; 4] = [
    HarnessId::CLAUDE,
    HarnessId::CODEX,
    HarnessId::ANTIGRAVITY,
    HarnessId::OPENCODE,
];

/// How long what was read is new enough where it is one thing among others.
const LATELY: Duration = Duration::from_secs(60);
/// What Claude Code's names for the connectors of the person's account begin
/// with.
const ACCOUNT: &str = "claude.ai ";
/// How many removed things can be put back.
const MOST_TRASHED: usize = 20;

const GONE: &str = "It isn’t there any more.";

type Said<T> = Result<T, Refusal>;

fn no<T>(why: impl Into<String>) -> Said<T> {
    Err(Refusal(why.into()))
}

/// What an agent's program said, or why its settings can't be read: a
/// sentence for the person. (What is under it is for nobody.)
fn said(err: anyhow::Error) -> Refusal {
    Refusal(err.to_string())
}

#[derive(Default)]
pub(crate) struct Board {
    seen: Mutex<HashMap<HarnessId, Seen>>,
    /// Whoever reads or changes an agent's settings, in turn.
    turns: Mutex<HashMap<HarnessId, Arc<tokio::sync::Mutex<()>>>>,
    pages: Mutex<HashMap<String, page::Page>>,
    packages: packages::Packages,
    /// What went to the trash, the oldest first.
    trashed: Mutex<Vec<(String, HarnessId, Trashed)>>,
    count: AtomicU64,
    /// What a phone was told that newer versions do, by plugin: of which
    /// version, and a mark of all that it does.
    pub(crate) told: Mutex<HashMap<(HarnessId, String), (String, String)>>,
    /// Changes that aren't over: the engine isn't to end in one.
    changes: Arc<AtomicUsize>,
}

/// One of them.
struct Changing(Arc<AtomicUsize>);

impl Drop for Changing {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Board {
    fn number(&self) -> u64 {
        self.count.fetch_add(1, Ordering::Relaxed)
    }

    fn begins(&self) -> Changing {
        self.changes.fetch_add(1, Ordering::SeqCst);
        Changing(self.changes.clone())
    }

    pub(crate) fn is_changing(&self) -> bool {
        self.changes.load(Ordering::SeqCst) > 0
    }
}

/// One agent, as it was last read.
#[derive(Clone, Default)]
struct Seen {
    phase: AgentPhase,
    setup: Setup,
    /// The names of the servers in each plugin's files, by its id.
    servers_of: HashMap<String, BTreeSet<String>>,
    /// The servers in its own settings, and whether each is an address.
    /// `None`: they can't be read, so what it says of them counts.
    own: Option<BTreeMap<String, bool>>,
    /// What it says of its servers. Not of any that is gone since.
    said: Vec<SaidOf>,
    skills: Vec<Skill>,
    /// The other agents that read each of those folders.
    readers: HashMap<PathBuf, Vec<HarnessId>>,
    extras: Vec<AgentExtra>,
    can_switch_skills: bool,
    /// What a project's chats leave out for each skill, by its folder.
    names_of: HashMap<PathBuf, Vec<String>>,
    /// What is being done, by its number.
    under_way: BTreeMap<u64, UnderWay>,
    signing_in: Vec<AgentItem>,
    read_at: Option<Instant>,
    /// When a phone last had all of it read.
    afar_at: Option<Instant>,
    /// The last one that was asked to read it.
    reader: u64,
    /// Whether somebody waits for how its servers are.
    wants_servers: bool,
    is_asking: bool,
}

#[derive(Clone)]
enum UnderWay {
    /// A switch, and where the person put it.
    Turn(AgentItem, bool),
    Busy(AgentBusy),
}

/// What is read of an agent at once.
struct Read {
    setup: Setup,
    servers_of: HashMap<String, BTreeSet<String>>,
    own: Option<BTreeMap<String, bool>>,
    skills: Vec<Skill>,
    readers: HashMap<PathBuf, Vec<HarnessId>>,
    extras: Vec<AgentExtra>,
    can_switch_skills: bool,
    names_of: HashMap<PathBuf, Vec<String>>,
}

impl Seen {
    /// Where the person put the switch of `item`, until its agent has done
    /// it.
    fn wanted(&self, item: &AgentItem) -> Option<bool> {
        let mut all = self.under_way.values().rev();
        all.find_map(|one| match one {
            UnderWay::Turn(of, is_on) if of == item => Some(*is_on),
            _ => None,
        })
    }

    /// Its servers in its own order, with what it said of each. One that is
    /// off may be left out of what it says.
    fn servers(&self) -> Vec<AgentServer> {
        let is_still = |one: &&SaidOf| match (one.from, &self.own) {
            (Some(ServerFrom::Settings), Some(own)) => own.contains_key(&one.name),
            (from, _) => from.is_some() && one.name != OUR_SERVER,
        };
        let shown: Vec<&SaidOf> = self.said.iter().filter(is_still).collect();
        let is_missing =
            |name: &str| name != OUR_SERVER && shown.iter().all(|one| one.name != name);
        let own = self.own.iter().flatten();
        let own = own.filter(|(name, _)| is_missing(name));
        let own = own.map(|(name, is_remote)| (name, *is_remote, ServerFrom::Settings));
        // (A connector of the person's Claude account is in no file here.)
        let off = self.setup.servers_off.iter();
        let off = off.filter(|name| name.starts_with(ACCOUNT) && is_missing(name));
        let off = off.map(|name| (name, true, ServerFrom::Account));
        let unasked = own
            .chain(off)
            .map(|(name, is_remote, from)| (name, is_remote, from, ServerState::Unknown));
        let all = shown.iter().map(|one| {
            let from = one.from.unwrap_or_default();
            (&one.name, one.is_remote, from, one.state.clone())
        });
        let made = all.chain(unasked).map(|(name, is_remote, from, state)| {
            let item = AgentItem::Server { name: name.clone() };
            let is_on = !self.setup.servers_off.contains(name);
            let is_on = self.wanted(&item).unwrap_or(is_on);
            AgentServer {
                title: catalog::title(name.strip_prefix(ACCOUNT).unwrap_or(name)),
                is_remote,
                from,
                state: if is_on { state } else { ServerState::Unknown },
                is_own: self.own.as_ref().is_some_and(|own| own.contains_key(name)),
                is_on,
                logo: None,
                name: name.clone(),
            }
        });
        let mut made: Vec<AgentServer> = made.collect();
        made.sort_by_key(|server| server.from == ServerFrom::Account);
        made
    }

    /// The server of a plugin that waits for the person to sign in.
    fn sign_in_of(&self, plugin: &str) -> Option<&str> {
        let slug = &self.setup.plugins.iter().find(|one| one.id == plugin)?.slug;
        let (before, own) = (format!("plugin:{slug}:"), self.servers_of.get(plugin));
        let is_it = |one: &&SaidOf| {
            let is_its =
                one.name.starts_with(&before) || own.is_some_and(|own| own.contains(&one.name));
            one.from.is_none() && one.state == ServerState::NeedsSignIn && is_its
        };
        self.said.iter().find(is_it).map(|one| &*one.name)
    }

    fn skill(&self, folder: &str) -> Said<&SkillAt> {
        let is_it = |skill: &&Skill| skill.at.folder.to_string_lossy() == folder;
        let skill = self.skills.iter().find(is_it);
        skill
            .map(|skill| &skill.at)
            .ok_or_else(|| Refusal(GONE.into()))
    }

    fn plugin(&self, id: &str) -> Said<&loft_protocol::AgentPlugin> {
        let mut plugins = self.setup.plugins.iter();
        let plugin = plugins.find(|plugin| plugin.id == id);
        plugin.ok_or_else(|| Refusal(GONE.into()))
    }

    /// The very thing that `item` names.
    fn thing(&self, item: &AgentItem) -> Said<Thing<'_>> {
        let gone = || Refusal(GONE.into());
        Ok(match item {
            AgentItem::Plugin { id } => Thing::Plugin(self.plugin(id)?),
            AgentItem::Skill { folder } => Thing::Skill(self.skill(folder)?),
            AgentItem::App { id } => {
                let app = self.setup.apps.iter().find(|app| app.key == *id);
                let app = app.ok_or_else(gone)?;
                Thing::App(&app.key, &app.name)
            }
            AgentItem::Server { name } => {
                let is_there = |one: &AgentServer| one.name == *name;
                if !self.servers().iter().any(is_there) {
                    return Err(gone());
                }
                let own = self.own.iter().flatten().map(|(name, _)| name);
                let mut all = (own.chain(self.said.iter().map(|one| &one.name)))
                    .chain(self.setup.servers_off.iter());
                Thing::Server(all.find(|one| *one == name).ok_or_else(gone)?)
            }
            AgentItem::File { .. } => return no("It has no switch."),
        })
    }

    fn take(&mut self, read: Read) {
        // (What it said before is still so, but not of one that was in its
        // settings and isn't any more.)
        if let (Some(before), Some(now)) = (&self.own, &read.own) {
            let is_gone = |name: &String| before.contains_key(name) && !now.contains_key(name);
            self.said
                .retain(|one| one.from != Some(ServerFrom::Settings) || !is_gone(&one.name));
        }
        self.phase = AgentPhase::Ready;
        self.setup = read.setup;
        self.servers_of = read.servers_of;
        self.own = read.own;
        self.skills = read.skills;
        self.readers = read.readers;
        self.extras = read.extras;
        self.can_switch_skills = read.can_switch_skills;
        self.names_of = read.names_of;
    }
}

/// The name a plugin of `offer` goes by with `agent`. `None`: it isn't from
/// one of its marketplaces.
fn id_of(offer: &Offer, agent: &HarnessId) -> Option<String> {
    let slug = offer.slug.as_ref()?;
    if offer.market.agent() != Some(agent.as_str()) {
        return None;
    }
    let market = match &*offer.market.0 {
        Market::CLAUDE => "claude-plugins-official",
        Market::DIRECTORY => "anthropic-plugin-directory",
        Market::CODEX => "openai-curated",
        // (Its list names no marketplace.)
        Market::ANTIGRAVITY => return Some(slug.clone()),
        _ => offer.market.name(),
    };
    Some(format!("{slug}@{market}"))
}

fn offer_for<'a>(card: &'a Listing, agent: &HarnessId) -> Option<&'a Offer> {
    card.offers
        .iter()
        .find(|offer| id_of(offer, agent).is_some())
}

/// The card of one that an agent has, and what of it is for that agent.
fn card_of<'a>(
    cards: &'a [Listing],
    id: &str,
    agent: &HarnessId,
) -> Option<(&'a Listing, &'a Offer)> {
    cards.iter().find_map(|card| {
        let is_it = |offer: &&Offer| id_of(offer, agent).as_deref() == Some(id);
        Some((card, card.offers.iter().find(is_it)?))
    })
}

/// The version that `offer` has of `plugin`, if that is a newer one: only
/// where both say one that can be compared.
fn newer(plugin: &loft_protocol::AgentPlugin, offer: &Offer) -> Option<String> {
    let (have, than) = (plugin.version.as_ref()?, offer.version.as_ref()?);
    is_older(have, than).then(|| than.clone())
}

/// An agent's program, and what of it was read, for one change.
struct Hands {
    agent: Agent,
    plugins: Box<dyn Plugins>,
    seen: Seen,
}

impl Hands {
    fn name(&self) -> String {
        self.agent.name()
    }

    /// The server in its settings, as it is now.
    fn server(&self, name: &str) -> Said<Option<OwnServer>> {
        let unread = |_| Refusal(format!("Aere couldn’t read {}’s settings.", self.name()));
        self.agent.server(name).map_err(unread)
    }
}

impl Core {
    fn seen_of(&self, agent: &HarnessId) -> Seen {
        let seen = lock(&self.board.seen);
        seen.get(agent).cloned().unwrap_or_default()
    }

    fn see<T>(&self, agent: &HarnessId, change: impl FnOnce(&mut Seen) -> T) -> T {
        let mut seen = lock(&self.board.seen);
        change(seen.entry(agent.clone()).or_default())
    }

    /// Whoever shows it asks again.
    fn tell_of(self: &Arc<Self>, agent: &HarnessId) {
        let event = Event::AgentHasChanged {
            agent: agent.clone(),
        };
        // (First, or a page would be asked for as it was.)
        self.tend_pages();
        if let Err(err) = self.commit(vec![event]) {
            tracing::warn!(?err, "say that an agent was read");
        }
    }

    fn is_used(&self, agent: &HarnessId) -> bool {
        crate::harness_config(&self.config(), agent).enabled
    }

    fn check_used(&self, agent: &HarnessId) -> Said<()> {
        match self.is_used(agent) {
            true => Ok(()),
            false => no(format!("{} is off.", crate::forks::harness_display(agent))),
        }
    }

    /// `None`: it isn't on this computer.
    fn hands(&self, agent: &HarnessId) -> Option<Hands> {
        let private = self.opts().paths.as_ref()?.private_dir();
        let of = self.shared_agent(agent)?;
        let plugins = of.harness.plugins(&of.env, of.binary.clone(), &private)?;
        Some(Hands {
            agent: of,
            plugins,
            seen: self.seen_of(agent),
        })
    }

    // -- reading ------------------------------------------------------------

    pub(crate) async fn look_at_agent(
        self: &Arc<Self>,
        agent: HarnessId,
        read: AgentRead,
    ) -> CoreResult<Response> {
        if !AGENTS.contains(&agent.as_str()) {
            return Err(ErrorBody::new(
                ErrorCode::NotFound,
                "There is no such agent.",
            ));
        }
        if read != AgentRead::No && self.is_used(&agent) {
            let (phase, read_at) = self.see(&agent, |seen| (seen.phase.clone(), seen.read_at));
            let is_loading = phase == AgentPhase::Loading;
            let is_unread = matches!(phase, AgentPhase::Idle | AgentPhase::Missing);
            let is_first = agent.as_str() == HarnessId::CLAUDE && read_at.is_none();
            match read {
                AgentRead::No => {}
                // (Nothing but Claude Code itself names the connectors of the
                // person's account.)
                AgentRead::Lately => {
                    let is_old = read_at.is_none_or(|at| at.elapsed() >= LATELY);
                    // (It may have been off since.)
                    if !is_loading && (is_old || phase == AgentPhase::Idle) {
                        self.read_soon(&agent, is_first, false);
                    }
                }
                AgentRead::Once if !is_unread => {}
                AgentRead::Once | AgentRead::Again => self.read_soon(&agent, true, true),
            }
            if matches!(read, AgentRead::Once | AgentRead::Again) {
                self.look_at_market(&agent);
            }
        }
        let (core, of) = (self.clone(), agent);
        let has = tokio::task::spawn_blocking(move || core.all_of_agent(&of));
        Ok(Response::AgentHas {
            has: Box::new(has.await.map_err(crate::internal)?),
        })
    }

    /// Reads what its marketplaces have, for pictures and newer versions.
    fn look_at_market(self: &Arc<Self>, agent: &HarnessId) {
        let (core, of) = (self.clone(), agent.clone());
        let look = move || {
            if of.as_str() == HarnessId::OPENCODE {
                return core.check_packages();
            }
            if let Some(shop) = core.shop() {
                shop.markets.load();
            }
        };
        in_the_background(look);
    }

    /// `asks`: how its servers are, too. `is_anew`: it may have been
    /// installed since Aere started.
    fn read_soon(self: &Arc<Self>, agent: &HarnessId, asks: bool, is_anew: bool) {
        let number = self.board.number();
        let is_new = self.see(agent, |seen| {
            seen.reader = number;
            seen.wants_servers |= asks;
            let is_new = !matches!(seen.phase, AgentPhase::Ready | AgentPhase::Loading);
            if is_new {
                seen.phase = AgentPhase::Loading;
            }
            is_new
        });
        if is_new {
            self.tell_of(agent);
        }
        let (core, agent) = (self.clone(), agent.clone());
        tokio::spawn(async move {
            let turn = core.turn_of(&agent);
            let _mine = turn.lock().await;
            // (Another one reads it after this.)
            if core.see(&agent, |seen| seen.reader == number) {
                core.read_now(&agent, is_anew).await;
            }
            // (Their marketplaces know a plugin's picture, and how its name
            // is written.)
            let has_some = core.see(&agent, |seen| !seen.setup.plugins.is_empty());
            if !is_anew && has_some && agent.as_str() != HarnessId::OPENCODE {
                core.look_at_market(&agent);
            }
        });
    }

    pub(crate) fn turn_of(&self, agent: &HarnessId) -> Arc<tokio::sync::Mutex<()>> {
        let mut turns = lock(&self.board.turns);
        turns.entry(agent.clone()).or_default().clone()
    }

    /// In its turn.
    async fn read_now(self: &Arc<Self>, agent: &HarnessId, is_anew: bool) {
        // (It may have been turned off while this waited.)
        if !self.is_used(agent) {
            self.see(agent, |seen| seen.phase = AgentPhase::Idle);
            return self.tell_of(agent);
        }
        self.env_async().await;
        let (core, of) = (self.clone(), agent.clone());
        let work = move || {
            let mut hands = core.hands(&of);
            if hands.is_none() && is_anew && core.opts().env_ready.is_some() {
                let env = loft_config::capture_login_env(Duration::from_secs(5));
                core.update_env(Arc::new(env));
                hands = core.hands(&of);
            }
            hands.map(|hands| {
                if core.look_at_left(&hands).is_err() {
                    tracing::warn!(agent = %of, "what was being added is looked at later");
                }
                let begun = core.moves_begun();
                let read = core.read_with(&hands)?;
                core.forget_gone_of(&of, begun, &read);
                core.holds_only_those_off(&of, &read.setup.plugins);
                Ok(read)
            })
        };
        let read = aside(work).await;
        self.see(agent, |seen| {
            seen.read_at = Some(Instant::now());
            match read {
                Ok(Some(Ok(read))) => seen.take(read),
                Ok(Some(Err(Refusal(why)))) => seen.phase = AgentPhase::Failed { why },
                Err(err) => seen.phase = AgentPhase::Failed { why: err.message },
                Ok(None) => {
                    *seen = Seen {
                        phase: AgentPhase::Missing,
                        under_way: std::mem::take(&mut seen.under_way),
                        signing_in: std::mem::take(&mut seen.signing_in),
                        read_at: seen.read_at,
                        afar_at: seen.afar_at,
                        reader: seen.reader,
                        is_asking: seen.is_asking,
                        ..Seen::default()
                    }
                }
            }
        });
        self.tell_of(agent);
        self.ask_servers(agent);
    }

    /// All that is read of an agent. Blocking.
    fn read_with(&self, hands: &Hands) -> Said<Read> {
        let Hands { agent, plugins, .. } = hands;
        let places = plugins.places();
        let skills = files::skills(&places);
        let at: Vec<SkillAt> = skills.iter().map(|skill| skill.at.clone()).collect();
        let mut setup = plugins.setup(&at).map_err(said)?;
        let mut servers_of = HashMap::new();
        for plugin in &mut setup.plugins {
            if let Some(folder) = &plugin.folder {
                let (summary, servers) = files::plugin(Path::new(folder));
                if plugin.summary.is_empty() {
                    plugin.summary = summary;
                }
                servers_of.insert(plugin.id.clone(), servers);
            }
        }
        // (Not why: that is a file with keys in it. Then what the agent says
        // of its servers counts.)
        let own = agent.servers().ok().flatten().map(|servers| {
            let own = servers.into_iter().filter(|own| own.name != OUR_SERVER);
            own.map(|own| (own.name, matches!(own.runs, Runs::Web(_))))
                .collect()
        });
        let mut read = Read {
            readers: self.readers_of(&agent.id(), &places),
            extras: [std::mem::take(&mut setup.apps), files::extras(&places)].concat(),
            can_switch_skills: plugins.can_switch_skills(),
            names_of: (at.iter())
                .map(|skill| (skill.folder.clone(), plugins.names_of(skill)))
                .collect(),
            setup,
            servers_of,
            own,
            skills,
        };
        read.setup.apps = (read.extras.iter())
            .filter(|extra| extra.kind == ExtraKind::App)
            .cloned()
            .collect();
        Ok(read)
    }

    /// What a project's chats leave out and `agent` doesn't have any more is
    /// forgotten. (Not when it has none at all: its files may be on their
    /// way.)
    fn forget_gone_of(&self, agent: &HarnessId, begun: u64, read: &Read) {
        let of = |names: BTreeSet<String>| {
            let is_some = (!names.is_empty()).then(|| (agent.0.clone(), names));
            is_some.into_iter().collect::<ByAgent>()
        };
        let servers = read.own.iter().filter(|own| !own.is_empty()).flatten();
        let servers = servers.map(|(name, _)| name.clone());
        let mut servers: BTreeSet<String> = servers.collect();
        if !servers.is_empty() {
            servers.extend(read.setup.servers_off.iter().cloned());
        }
        // (One in the trash can come back.)
        let is_in_trash = lock(&self.board.trashed)
            .iter()
            .any(|(_, of, _)| of == agent);
        let skills = read.names_of.values().filter(|_| !is_in_trash).flatten();
        self.forget_gone_everywhere(begun, of(servers), &of(skills.cloned().collect()));
    }

    /// The other agents on this computer that look for skills in the same
    /// folders.
    fn readers_of(&self, agent: &HarnessId, places: &Places) -> HashMap<PathBuf, Vec<HarnessId>> {
        let mut readers: HashMap<PathBuf, Vec<HarnessId>> = HashMap::new();
        for id in AGENTS.map(|id| HarnessId(id.into())) {
            if id == *agent {
                continue;
            }
            let Some(other) = self.hands(&id) else {
                continue;
            };
            let its = other.plugins.places().skills;
            for place in places.skills.iter().filter(|place| its.contains(place)) {
                readers.entry(place.clone()).or_default().push(id.clone());
            }
        }
        readers
    }

    /// Asks its servers how they are, once at a time, and once more when
    /// something changed meanwhile.
    fn ask_servers(self: &Arc<Self>, agent: &HarnessId) {
        let is_mine = self.see(agent, |seen| {
            let is_mine = seen.wants_servers && !seen.is_asking && seen.phase == AgentPhase::Ready;
            seen.is_asking |= is_mine;
            is_mine
        });
        if !is_mine {
            return;
        }
        let (core, of) = (self.clone(), agent.clone());
        let ask = move || {
            loop {
                core.see(&of, |seen| seen.wants_servers = false);
                let said = (core.is_used(&of).then(|| core.hands(&of)).flatten())
                    .map(|hands| hands.plugins.ask_servers());
                let is_again = core.see(&of, |seen| {
                    // (What it said may be from before.)
                    if seen.wants_servers && core.is_used(&of) {
                        return true;
                    }
                    seen.is_asking = false;
                    if let Some(Ok(Some(said))) = said {
                        seen.said = said;
                    }
                    false
                });
                if !is_again {
                    return core.tell_of(&of);
                }
            }
        };
        if !in_the_background(ask) {
            self.see(agent, |seen| seen.is_asking = false);
        }
    }

    /// What is known of `agent`, as it is shown.
    fn all_of_agent(self: &Arc<Self>, agent: &HarnessId) -> AgentHas {
        let seen = self.seen_of(agent);
        let mut has = AgentHas::of(agent.clone());
        if !self.is_used(agent) {
            has.phase = AgentPhase::Off;
            return has;
        }
        has.phase = seen.phase.clone();
        // (Only what the marketplaces said already: nothing is asked here.)
        let cards = self.shop.get().map(|shop| shop.markets.cards());
        let cards = cards.as_ref().map_or(&[][..], |cards| &cards[..]);
        let namesake = |title: &str| {
            let title = title.to_lowercase();
            let is_it = |card: &&Listing| card.logo.is_some() && card.name.to_lowercase() == title;
            cards.iter().find(is_it).and_then(|card| card.logo.clone())
        };
        let names: HashMap<String, (&Listing, &Offer)> = (cards.iter())
            .filter(|_| !seen.setup.plugins.is_empty())
            .flat_map(|card| card.offers.iter().map(move |offer| (card, offer)))
            .filter_map(|(card, offer)| Some((id_of(offer, agent)?, (card, offer))))
            .fold(HashMap::new(), |mut all, (id, of)| {
                all.entry(id).or_insert(of);
                all
            });
        has.plugins = (seen.setup.plugins.iter().cloned())
            .map(|mut plugin| {
                let item = AgentItem::Plugin {
                    id: plugin.id.clone(),
                };
                plugin.is_on = seen.wanted(&item).unwrap_or(plugin.is_on);
                plugin.needs_sign_in = plugin.is_on && seen.sign_in_of(&plugin.id).is_some();
                if let Some((card, offer)) = names.get(&plugin.id) {
                    plugin.can_move = true;
                    plugin.logo = plugin.logo.take().or_else(|| card.logo.clone());
                    plugin.update = newer(&plugin, offer);
                    if plugin.summary.is_empty() {
                        plugin.summary = card.description.clone();
                    }
                }
                if plugin.marketplace.as_deref() == Some("npm") {
                    plugin.update = self.board.packages.newer(&plugin);
                }
                if plugin.title.is_empty() {
                    plugin.title = catalog::title(&plugin.slug);
                }
                plugin
            })
            .collect();
        has.servers = seen.servers();
        for server in &mut has.servers {
            server.logo = namesake(&server.title);
        }
        has.skills = (seen.skills.iter())
            .map(|skill| {
                let folder = skill.at.folder.to_string_lossy().into_owned();
                let item = AgentItem::Skill {
                    folder: folder.clone(),
                };
                let is_on = !seen.setup.skills_off.contains(&skill.at.folder);
                let is_on = seen.wanted(&item).unwrap_or(is_on);
                AgentSkill {
                    name: skill.at.name.clone(),
                    summary: skill.summary.clone(),
                    shared_with: seen.readers.get(&skill.place).cloned().unwrap_or_default(),
                    is_on: seen.can_switch_skills.then_some(is_on),
                    folder,
                }
            })
            .collect();
        has.extras = seen.extras.clone();
        for extra in &mut has.extras {
            if extra.kind == ExtraKind::App {
                let id = extra.key.clone();
                let wanted = seen.wanted(&AgentItem::App { id });
                extra.is_on = wanted.or(extra.is_on);
            }
        }
        let busy = seen.under_way.values().filter_map(|one| match one {
            UnderWay::Busy(busy) => Some(busy.clone()),
            UnderWay::Turn(..) => None,
        });
        has.busy = busy.collect();
        has.signing_in = seen.signing_in.clone();
        has.parts = self.parts_of(&seen, &has);
        has
    }

    /// What of it a project's chats can go without, each as its agent calls
    /// it.
    fn parts_of(&self, seen: &Seen, has: &AgentHas) -> Vec<(AgentItem, LeftOut)> {
        let Some(of) = self.shared_agent(&has.agent) else {
            return Vec::new();
        };
        let plugins = has.plugins.iter().map(|plugin| {
            let id = plugin.id.clone();
            (AgentItem::Plugin { id }, LeftOut::of_plugins([&*plugin.id]))
        });
        let servers = has.servers.iter().map(|server| {
            let name = server.name.clone();
            let part = LeftOut::of_servers([&*server.name]);
            (AgentItem::Server { name }, part)
        });
        let skills = has.skills.iter().map(|skill| {
            let names = seen.names_of.get(Path::new(&skill.folder));
            let part = LeftOut::of_skills(names.cloned().unwrap_or_default());
            let folder = skill.folder.clone();
            (AgentItem::Skill { folder }, part)
        });
        let apps = has.extras.iter();
        let apps = apps.filter(|extra| extra.kind == ExtraKind::App);
        let apps = apps.map(|app| {
            let part = LeftOut::of_apps([&*app.key]);
            let id = app.key.clone();
            (AgentItem::App { id }, part)
        });
        let all = plugins.chain(servers).chain(skills).chain(apps);
        let can = |(_, part): &(AgentItem, LeftOut)| {
            !part.is_empty() && of.harness.can_go_without(&of.args, part)
        };
        all.filter(can).collect()
    }
}

/// On a thread of its own, which nobody waits for. Whether it is.
fn in_the_background(work: impl FnOnce() + Send + 'static) -> bool {
    let thread = std::thread::Builder::new().name("agents' plugins".into());
    match thread.spawn(work) {
        Ok(_) => true,
        Err(err) => {
            tracing::warn!(%err, "an agent can't be asked");
            false
        }
    }
}
