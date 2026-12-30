// Changed for Aere Agents: new here.
//! The MCP servers agents have in the person's own settings, seen from one
//! project (`loft_harness::own`).
//!
//! - One can be **off here**: the project's chats start without it
//!   (`Given::without`). Nothing is written into the agent's settings, and
//!   its other chats have it.
//! - One can **move here**: it becomes a tool of the project's own, and is
//!   taken out of the settings of the agents that had it, each in that
//!   agent's own way. It is tried first, and saved here before it is taken
//!   out there, so that it is never in neither place. It can move back the
//!   same way.
//!
//! Only the person asks for a move. (What else they change in an agent's
//! settings is in `agent_plugins.rs`.) A move that was begun runs to its end,
//! also when nobody waits for it any more. What a server runs and its keys
//! are in no log and in nothing that is said here.

use crate::project_servers::{GONE, aside, id_of, refused};
use crate::thread::ThreadCmd;
use crate::{Core, CoreResult, OUR_SERVER};
use aere_kit::{ByAgent, Draft, Found, Keys, Kit, Origin, Refusal, Tool};
use aere_servers::{Launch, Stop, words};
use loft_harness::Harness;
use loft_harness::own::{MOST_SERVERS, OwnServer, Runs};
use loft_protocol::{
    AgentsTool, AgentsTools, ErrorBody, ErrorCode, HarnessId, LeftOut, LeftOutBy, ProjectId,
    Response,
};
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, TryLockError};
use tokio::runtime::Handle;
use uuid::Uuid;

/// The order in which agents are named.
const ORDER: [&str; 4] = [
    HarnessId::CLAUDE,
    HarnessId::CODEX,
    HarnessId::OPENCODE,
    HarnessId::ANTIGRAVITY,
];

/// What the names of the servers of the person's own account begin with:
/// they are in no settings file.
const ACCOUNT: &str = "claude.ai ";

/// Characters of a name.
const LONGEST: usize = 300;

const CHANGED: &str = "Its settings changed just now. Try again.";
/// How long whoever only looks at the settings may take.
const LOOKS: std::time::Duration = std::time::Duration::from_millis(500);

type Said<T> = Result<T, Refusal>;

fn no<T>(why: impl Into<String>) -> Said<T> {
    Err(Refusal(why.into()))
}

/// An agent of the person's, ready to be asked for its settings.
#[derive(Clone)]
pub(crate) struct Agent {
    pub(crate) harness: Arc<dyn Harness>,
    pub(crate) env: Arc<HashMap<String, String>>,
    pub(crate) binary: Option<PathBuf>,
    /// What the person has it started with.
    pub(crate) args: Arc<[String]>,
}

impl Agent {
    pub(crate) fn id(&self) -> HarnessId {
        self.harness.id()
    }

    pub(crate) fn name(&self) -> String {
        crate::forks::harness_display(&self.id())
    }

    /// `None`: it has no such settings, or isn't on this computer.
    pub(crate) fn servers(&self) -> anyhow::Result<Option<Vec<OwnServer>>> {
        self.harness.own_servers(&self.env, self.binary.clone())
    }

    /// The one called `name`, now.
    pub(crate) fn server(&self, name: &str) -> anyhow::Result<Option<OwnServer>> {
        let servers = self.servers()?.unwrap_or_default();
        Ok(servers.into_iter().find(|server| server.name == name))
    }

    pub(crate) fn remove(&self, server: &OwnServer) -> anyhow::Result<()> {
        let binary = self.binary.clone();
        self.harness.remove_own_server(&self.env, binary, server)
    }

    pub(crate) fn add(&self, server: &OwnServer) -> anyhow::Result<()> {
        let binary = self.binary.clone();
        self.harness.add_own_server(&self.env, binary, server)
    }
}

/// One server, and the agents that have it.
struct Shared {
    server: OwnServer,
    agents: Vec<Agent>,
    /// Those of them that can't go without it in a project.
    always: Vec<HarnessId>,
    obstacle: Option<String>,
}

#[derive(Default)]
struct There {
    tools: Vec<Shared>,
    unread: Vec<HarnessId>,
    /// Every name in the settings that could be read, also of those that are
    /// off there. None of an agent that has no servers at all: its file may
    /// be missing for a moment.
    names: ByAgent,
}

/// "Claude Code, Codex and OpenCode"
fn names(agents: &[String]) -> String {
    match agents {
        [] => String::new(),
        [one] => one.clone(),
        [all @ .., last] => format!("{} and {last}", all.join(", ")),
    }
}

fn names_of(agents: &[Agent]) -> String {
    names(&agents.iter().map(Agent::name).collect::<Vec<_>>())
}

/// Its command as a line that is read back as the same words, or its
/// address.
fn target(runs: &Runs) -> String {
    match runs {
        Runs::Web(url) => url.clone(),
        Runs::Program(line) => {
            let words = line.iter().map(|word| words::quoted(word));
            words.collect::<Vec<_>>().join(" ")
        }
    }
}

/// `tool` as an agent's settings have it. `None`: it can't be read.
fn as_own(name: &str, tool: &Tool, keys: &Keys) -> Option<OwnServer> {
    let runs = match tool.is_web() {
        true => Runs::Web(tool.target.trim().to_owned()),
        false => Runs::Program(words::split(&tool.target, std::env::home_dir().as_deref())?),
    };
    Some(OwnServer {
        name: name.to_owned(),
        is_on: true,
        runs,
        keys: keys.clone(),
        obstacle: None,
    })
}

/// In a sentence, and without the keys of `server`, which a program may
/// repeat in what it says. Some have one among their arguments, or in their
/// address.
pub(crate) fn sentence(err: &anyhow::Error, server: &OwnServer) -> String {
    let (keys, secrets) = (server.keys.clone(), Vec::new());
    let launch = match &server.runs {
        Runs::Program(line) => Some(Launch::Program {
            command: line.first().cloned().unwrap_or_default(),
            args: line.iter().skip(1).cloned().collect(),
            keys,
            vars: Default::default(),
            path: None,
            folder: None,
            secrets,
        }),
        Runs::Web(url) => url.parse().ok().map(|url| Launch::Web {
            url,
            headers: keys,
            secrets,
        }),
    };
    let own = || server.keys.values().cloned().collect();
    let mut secrets = launch.map_or_else(own, |launch| launch.secrets());
    // (Some say what was wrong as JSON, where a key may be written otherwise.)
    let written = |secret: &String| {
        let text = serde_json::to_string(secret).ok()?;
        let text = text.strip_prefix('"')?.strip_suffix('"')?;
        (text != secret).then(|| text.to_owned())
    };
    let otherwise: Vec<_> = secrets.iter().filter_map(written).collect();
    secrets.extend(otherwise);
    words::sentence(&format!("{err:#}"), &secrets)
}

/// How a move ended: the tool, and what is to be said of agents that may
/// still have it.
type Moved = (Uuid, Vec<String>);

impl Core {
    fn shared_agents(&self) -> Vec<Agent> {
        let config = self.config();
        let place = |id: &str| ORDER.iter().position(|one| *one == id);
        let mut ids: Vec<HarnessId> = self.harness_ids();
        ids.sort_by_key(|id| (place(id.as_str()).unwrap_or(ORDER.len()), id.0.clone()));
        let agents = ids.iter().filter_map(|id| self.agent_with(id, &config));
        agents.collect()
    }

    pub(crate) fn shared_agent(&self, id: &HarnessId) -> Option<Agent> {
        self.agent_with(id, &self.config())
    }

    fn agent_with(&self, id: &HarnessId, config: &loft_config::Config) -> Option<Agent> {
        let config = crate::harness_config(config, id);
        Some(Agent {
            harness: self.harness(id)?,
            env: Arc::new(self.env_with_keys(id, &self.env(), &config)),
            binary: (config.path != "auto").then(|| PathBuf::from(&config.path)),
            args: config.extra_args.into(),
        })
    }

    /// What every agent on this computer has in its own settings, read now.
    /// Aere's own server isn't one of them. Blocking.
    fn shared_there(&self) -> There {
        let mut there = There::default();
        for agent in self.shared_agents() {
            let servers = match agent.servers() {
                Ok(None) => continue,
                Ok(Some(servers)) if servers.len() <= MOST_SERVERS => servers,
                Ok(Some(_)) | Err(_) => {
                    // (Not why: that is a file with keys in it.)
                    tracing::warn!(agent = %agent.id(), "an agent's own settings can't be read");
                    there.unread.push(agent.id());
                    continue;
                }
            };
            if !servers.is_empty() {
                let all = servers.iter().map(|server| server.name.clone());
                there.names.insert(agent.id().0, all.collect());
            }
            let on = |server: &OwnServer| {
                let is_named = server.name.chars().count() <= LONGEST && !server.name.is_empty();
                server.is_on && is_named && server.name != OUR_SERVER
            };
            for server in servers.into_iter().filter(on) {
                let can = agent
                    .harness
                    .can_go_without(&agent.args, &LeftOut::of_servers([&*server.name]));
                let always = (!can).then(|| agent.id());
                let mut tools = there.tools.iter_mut();
                let same = tools.find(|tool| {
                    tool.server.name == server.name && tool.server.runs_the_same(&server)
                });
                match same {
                    Some(tool) => {
                        tool.agents.push(agent.clone());
                        tool.always.extend(always);
                        tool.obstacle = tool.obstacle.take().or(server.obstacle);
                    }
                    None => there.tools.push(Shared {
                        obstacle: server.obstacle.clone(),
                        agents: vec![agent.clone()],
                        always: always.into_iter().collect(),
                        server,
                    }),
                }
            }
        }
        let name = |tool: &Shared| (tool.server.name.to_lowercase(), tool.server.name.clone());
        there.tools.sort_by_key(name);
        there
    }

    /// Reads them, and forgets what is off in the project and isn't there any
    /// more.
    pub(crate) async fn agents_tools(
        self: &Arc<Self>,
        project: &ProjectId,
    ) -> CoreResult<Response> {
        let kit = self.kit_of(project)?;
        self.env_async().await;
        let (core, of) = (self.clone(), project.clone());
        let find = move || {
            let begun = || core.servers.moves.load(Ordering::SeqCst);
            let before = begun();
            let is_moving = matches!(
                core.servers.moving.try_lock(),
                Err(TryLockError::WouldBlock)
            );
            let there = core.shared_there();
            // (One that moves is in neither place for a moment.)
            if !is_moving && begun() == before {
                let has = core.with_moved(there.names.clone());
                match has.and_then(|has| Self::forget_gone(&kit, &has, &ByAgent::new())) {
                    Ok(true) => core.tools_changed(&of),
                    Ok(false) => {}
                    Err(why) => tracing::warn!(%why, "names that are gone stay"),
                }
            }
            there
        };
        let there = aside(find).await?;
        let shown = |tool: Shared| AgentsTool {
            seen: self.seen(&tool.server),
            name: tool.server.name,
            agents: tool.agents.iter().map(Agent::id).collect(),
            always: tool.always,
            obstacle: tool.obstacle,
        };
        Ok(Response::AgentsTools {
            found: AgentsTools {
                tools: there.tools.into_iter().map(shown).collect(),
                unread: there.unread,
            },
        })
    }

    /// What is off in the project of what no agent has any more, `has` being
    /// what they have. One that moved into a project can go back, and is off
    /// here then as it was. (A plugin's and an app's name is its alone.)
    fn forget_gone(kit: &Kit, has: &ByAgent, skills: &ByAgent) -> Said<bool> {
        kit.forget_gone(|agent, off| {
            let gone = |of: &BTreeSet<String>, has: &ByAgent| -> BTreeSet<String> {
                let Some(has) = has.get(&agent.0) else {
                    return BTreeSet::new();
                };
                of.difference(has).cloned().collect()
            };
            let mut servers = gone(&off.servers, has);
            servers.retain(|name| !name.starts_with(ACCOUNT));
            LeftOut {
                servers,
                skills: gone(&off.skills, skills),
                ..LeftOut::default()
            }
        })
    }

    /// `has` with what moved into any project.
    fn with_moved(&self, mut has: ByAgent) -> Said<ByAgent> {
        let moved = self.places.as_ref().map(|places| places.kits().moved_in());
        for (agent, names) in moved.transpose()?.unwrap_or_default() {
            if let Some(has) = has.get_mut(&agent) {
                has.extend(names);
            }
        }
        Ok(has)
    }

    /// An agent was read, and has these: the same for every project. One
    /// that is given such a name later isn't off without the person knowing.
    /// `begun`: how many tools had moved before it was read. Blocking.
    pub(crate) fn forget_gone_everywhere(&self, begun: u64, has: ByAgent, skills: &ByAgent) {
        if has.is_empty() && skills.is_empty() {
            return;
        }
        let forget = || -> Said<()> {
            let projects = self.with_store(|store| store.projects());
            let projects = projects.map_err(|why| Refusal(why.message))?;
            let kits = projects
                .iter()
                .filter_map(|it| Some((&it.id, self.kit_of(&it.id).ok()?)));
            // (Most have nothing off, and one that can't be read stays.)
            let is_some = |kit: &Kit| kit.off_here().is_ok_and(|off| !off.is_empty());
            let kits: Vec<_> = kits.filter(|(_, kit)| is_some(kit)).collect();
            if kits.is_empty() {
                return Ok(());
            }
            let Ok(_still) = self.servers.moving.try_lock() else {
                return Ok(());
            };
            if self.moves_begun() != begun {
                return Ok(());
            }
            let has = self.with_moved(has)?;
            for (project, kit) in kits {
                if Self::forget_gone(&kit, &has, skills)? {
                    self.tools_changed(project);
                }
            }
            Ok(())
        };
        if let Err(why) = forget() {
            tracing::warn!(%why, "names that are gone stay");
        }
    }

    pub(crate) fn moves_begun(&self) -> u64 {
        self.servers.moves.load(Ordering::SeqCst)
    }

    /// Tells `server` from any other that has its name.
    fn seen(&self, server: &OwnServer) -> String {
        use std::hash::BuildHasher as _;
        let print = (self.servers.salt).hash_one((&server.name, &server.runs, &server.keys));
        format!("{print:016x}")
    }

    /// The project's chats with `agents` start again as soon as they have
    /// nothing under way: an agent reads its settings, and is told what it
    /// goes without, only as it starts. Nobody waits for that here.
    /// (`on`: a tool moves on a thread that isn't the runtime's.)
    fn start_again(self: &Arc<Self>, on: &Handle, project: &ProjectId, agents: Vec<HarnessId>) {
        let threads = match self.with_store(|store| store.threads_of(project)) {
            Ok(threads) => threads,
            Err(why) => {
                tracing::warn!(err = %why.message, "open chats keep an agent's tools as they were");
                return;
            }
        };
        let (mut waits, mut open_ones) = (Vec::new(), Vec::new());
        {
            let open = crate::lock(&self.threads);
            for (id, thread) in threads.iter().filter_map(|it| open.get_key_value(&it.id)) {
                open_ones.push(id.clone());
                for agent in agents.iter().cloned() {
                    let (done, over) = tokio::sync::oneshot::channel();
                    if thread.send(ThreadCmd::Rest { agent, done }).is_ok() {
                        waits.push(over);
                    }
                }
            }
        }
        if waits.is_empty() {
            return;
        }
        let (core, of) = (Arc::downgrade(self), project.clone());
        on.spawn(async move {
            for over in waits {
                _ = over.await;
            }
            // By now it is known which of them aren't done.
            let Some(core) = core.upgrade() else { return };
            if core.has_late_agents(&open_ones) && core.project(&of).is_ok() {
                core.tools_changed(&of);
            }
        });
    }

    /// `parts` of what agents have for all chats, in this project's.
    pub(crate) async fn turn_agents(
        self: &Arc<Self>,
        project: &ProjectId,
        mut parts: LeftOutBy,
        is_on: bool,
    ) -> CoreResult<()> {
        let config = self.config();
        parts.retain(|id, part| {
            let args = || crate::harness_config(&config, id).extra_args;
            let harness = self.harness(id);
            let can = || harness.is_some_and(|it| it.can_go_without(&args(), part));
            !part.is_empty() && !part.servers.contains(OUR_SERVER) && (is_on || can())
        });
        if parts.is_empty() {
            return Err(refused("It can’t be turned off for one project."));
        }
        let to = parts.keys().cloned().collect();
        let turn = move |kit: &Kit| kit.turn_here(&parts, is_on);
        self.with_kit(project, turn).await?;
        self.start_again(&Handle::current(), project, to);
        Ok(())
    }

    /// Until nothing else moves, or is added or removed. (What only looks is
    /// done in a moment.) Blocking.
    pub(crate) fn alone_with_servers(&self) -> Said<std::sync::MutexGuard<'_, ()>> {
        let begun = std::time::Instant::now();
        loop {
            match self.servers.moving.try_lock() {
                Ok(alone) => return Ok(alone),
                Err(TryLockError::Poisoned(alone)) => return Ok(alone.into_inner()),
                Err(TryLockError::WouldBlock) if begun.elapsed() < LOOKS => {
                    std::thread::sleep(LOOKS / 20);
                }
                Err(TryLockError::WouldBlock) => {
                    return no("Another tool is moving right now. Try again in a moment.");
                }
            }
        }
    }

    /// One move at a time: another one would look at settings that this one
    /// is about to change. Whatever becomes of who asked, `work` ends.
    async fn moves(
        self: &Arc<Self>,
        project: &ProjectId,
        work: impl FnOnce(&Arc<Self>, &Kit) -> Said<Moved> + Send + 'static,
    ) -> CoreResult<Response> {
        let kit = self.kit_of(project)?;
        self.env_async().await;
        let (core, of) = (self.clone(), project.clone());
        let work = move || {
            let _alone = core.alone_with_servers()?;
            core.servers.moves.fetch_add(1, Ordering::SeqCst);
            let moved = work(&core, &kit);
            core.tools_changed(&of);
            moved
        };
        // (A thread of its own, which goes on without whoever waits here.)
        let (tool, left) = aside(work).await?.map_err(|why| refused(why.0))?;
        Ok(Response::ToolMoved {
            tool_id: tool.to_string(),
            left,
        })
    }

    pub(crate) async fn move_tool_here(
        self: &Arc<Self>,
        project: &ProjectId,
        name: String,
        agents: Vec<HarnessId>,
        seen: String,
    ) -> CoreResult<Response> {
        self.check_not_archived(&self.project(project)?)?;
        let of = project.clone();
        let (to, had, on) = (project.clone(), agents.clone(), Handle::current());
        let work = move |core: &Arc<Self>, kit: &Kit| {
            let is_it = |tool: &Shared| {
                let ids = tool.agents.iter().map(Agent::id);
                tool.server.name == name
                    && ids.eq(agents.iter().cloned())
                    && core.seen(&tool.server) == seen
            };
            let moved = core.move_here(kit, &of, &name, None, is_it)?;
            // (Or an open chat goes on with its agent's own, whatever the
            // person says of the project's.)
            core.start_again(&on, &to, had);
            Ok(moved)
        };
        let moved = self.moves(project, work).await;
        self.read_agents_again();
        moved
    }

    /// `name` of `agent` alone. What is to be said of it.
    pub(crate) async fn move_from(
        self: &Arc<Self>,
        project: &ProjectId,
        name: String,
        agent: HarnessId,
    ) -> CoreResult<Option<String>> {
        self.check_not_archived(&self.project(project)?)?;
        let (of, on) = (project.clone(), Handle::current());
        let work = move |core: &Arc<Self>, kit: &Kit| {
            let is_it = |tool: &Shared| {
                tool.server.name == name && tool.agents.iter().any(|one| one.id() == agent)
            };
            let moved = core.move_here(kit, &of, &name, Some(&agent), is_it)?;
            core.start_again(&on, &of, vec![agent]);
            Ok(moved)
        };
        match self.moves(project, work).await? {
            Response::ToolMoved { left, .. } => Ok(left.into_iter().next()),
            _ => Ok(None),
        }
    }

    fn move_here(
        self: &Arc<Self>,
        kit: &Kit,
        project: &ProjectId,
        name: &str,
        // (Only this agent's: the others keep theirs.)
        only: Option<&HarnessId>,
        is_it: impl Fn(&Shared) -> bool,
    ) -> Said<Moved> {
        let find = || {
            let mut found = self.shared_there().tools.into_iter().find(&is_it)?;
            let is_one = |agent: &Agent| only.is_none_or(|only| agent.id() == *only);
            found.agents.retain(is_one);
            Some(found)
        };
        let Some(found) = find() else {
            return no(match only {
                None => CHANGED,
                Some(_) => "Turn it on first, then move it.",
            });
        };
        if let Some(why) = found.obstacle {
            return no(why);
        }
        let (server, agents) = (found.server, found.agents);
        if let Some((key, _)) = server.keys.iter().find(|(_, value)| value.is_empty()) {
            let key = words::sentence(key, &[]);
            return no(format!("Its key {key} is empty."));
        }
        let keys = server.keys.iter();
        let draft = Draft {
            id: Uuid::now_v7(),
            name: name.to_owned(),
            target: target(&server.runs),
            keys: (keys.map(|(name, value)| (name.clone(), Some(value.clone())))).collect(),
        };
        let (tool, keys) = kit.drafted(draft.clone())?;
        // (Quoted, or cut, it could be another one.)
        if !as_own(name, &tool, &keys).is_some_and(|own| own.runs_the_same(&server)) {
            return no("Aere can’t read what it runs.");
        }
        let checked = self.try_tool(kit, project, &tool, &keys, &Stop::default());
        // (Its agents have a sign-in of their own, which could end when it is
        // taken out of their settings.)
        if checked.sign_in.is_some() {
            return no(
                "It wants a sign-in, which can’t move. Its agents keep it. To have it here, use Set Up a Tool… and sign in.",
            );
        }
        if let Some(why) = checked.problem {
            return no(format!(
                "It didn’t start from here, so it stays where it is: {why}"
            ));
        }

        // (That took a while: only what was tried is taken out.)
        let is_still = |now: Shared| now.server == server;
        if !find().is_some_and(is_still) {
            return no(CHANGED);
        }
        let is_here = || self.project(project).is_ok();
        const PROJECT_GONE: &str = "The project is gone.";
        if !is_here() {
            return no(PROJECT_GONE);
        }
        let origin = Origin {
            name: name.to_owned(),
            agents: agents.iter().map(|agent| agent.id().0).collect(),
        };
        let found = Found::Works(checked.tools.len() as u32);
        kit.take_in(draft, &found, origin)?;
        if !is_here() {
            // (Deleted while it was saved: nothing of it stays.)
            self.never_came(kit, project, tool.id)?;
            return no(PROJECT_GONE);
        }
        let is_in = || is_here() && kit.has_tool(tool.id).unwrap_or(true);

        // The project has it now. From here on what an agent's settings say
        // counts, not how its command ended: one that ran out of time may
        // have done its work.
        let (mut went, mut unsure, mut left) = (Vec::new(), Vec::new(), Vec::new());
        for agent in &agents {
            if !is_in() {
                break;
            }
            // Never another one that took its name since.
            match agent.server(name) {
                Ok(Some(now)) if now == server => {}
                Ok(Some(_)) => {
                    left.push(format!("{} has another {name} by now.", agent.name()));
                    continue;
                }
                Ok(None) => {
                    went.push(agent.clone());
                    continue;
                }
                Err(_) => {
                    left.push(format!("Aere couldn’t read {}’s settings.", agent.name()));
                    continue;
                }
            }
            let removed = agent.remove(&server);
            match agent.server(name) {
                Ok(None) => went.push(agent.clone()),
                Ok(Some(_)) => left.push(match removed {
                    Err(err) => sentence(&err, &server),
                    Ok(()) => format!("{} still has it.", agent.name()),
                }),
                Err(_) => {
                    unsure.push(agent.clone());
                    let name = agent.name();
                    left.push(format!("Aere can’t tell whether {name} still has it."));
                }
            }
        }

        if !is_in() {
            // It, or the project, was deleted meanwhile: it goes back to all
            // it came from. (Whoever still has it says so.)
            let lost: Vec<String> = (went.iter().chain(&unsure))
                .filter_map(|agent| put_in(agent, &server).err())
                .map(|why| why.0)
                .collect();
            if lost.is_empty() {
                // The project may still come back: then without this.
                self.never_came(kit, project, tool.id)?;
                return no(format!(
                    "It was removed from the project meanwhile, so it is back with {}.",
                    names_of(&agents)
                ));
            }
            return no(format!(
                "It was removed from the project meanwhile, and it couldn’t go back: {}",
                lost.join(" ")
            ));
        }
        if went.is_empty() && unsure.is_empty() {
            kit.give_away(tool.id)?;
            let why = left.into_iter().next();
            return no(why.unwrap_or_else(|| CHANGED.into()));
        }
        // (It goes back to those that may have lost it, too.)
        let may_lack = |agent: &&Agent| {
            let mut all = went.iter().chain(&unsure);
            all.any(|one| one.id() == agent.id())
        };
        let from: Vec<Agent> = agents.iter().filter(may_lack).cloned().collect();
        let ids = |agents: &[Agent]| agents.iter().map(|agent| agent.id().0).collect::<Vec<_>>();
        // (Neither keeps it from having moved.)
        if from.len() != agents.len()
            && let Err(why) = kit.note_origin(tool.id, ids(&from))
        {
            tracing::warn!(%why, "where a tool came from isn't noted");
        }
        let here = |agents: &[Agent]| {
            let of = |agent: &Agent| (agent.id(), LeftOut::of_servers([name]));
            agents.iter().map(of).collect()
        };
        // Off here meant this one. Moved back, or another one of that name, it
        // starts on.
        if !went.is_empty()
            && let Err(why) = kit.turn_here(&here(&went), true)
        {
            tracing::warn!(%why, "the name of a tool that moved stays off");
        }
        Ok((tool.id, left))
    }

    /// A tool that was saved in a project that was deleted meanwhile. One
    /// that is only set aside keeps the rest.
    fn never_came(&self, kit: &Kit, project: &ProjectId, tool: Uuid) -> Said<()> {
        match self.with_store(|store| store.project_even_aside(project)) {
            Ok(None) => Ok(kit.forget()?),
            _ => kit.give_away(tool).map(|_| ()),
        }
    }

    pub(crate) async fn move_tool_back(
        self: &Arc<Self>,
        project: &ProjectId,
        id: &str,
    ) -> CoreResult<Response> {
        let (of, id, on) = (project.clone(), id_of(id)?, Handle::current());
        if matches!(self.kit_of(project)?.has_tool(id), Ok(false)) {
            return Err(ErrorBody::new(ErrorCode::NotFound, GONE));
        }
        let work = move |core: &Arc<Self>, kit: &Kit| {
            let origin = kit.tool(id)?.origin;
            core.move_back(kit, id)?;
            core.stop_sign_in(id);
            core.end_tools(&of, [id]);
            // (An open chat has neither the project's nor its agent's.)
            let agents = origin.into_iter().flat_map(|origin| origin.agents);
            core.start_again(&on, &of, agents.map(HarnessId).collect());
            Ok((id, Vec::new()))
        };
        let moved = self.moves(project, work).await;
        self.read_agents_again();
        moved
    }

    /// Puts it, as it is now, into the settings of the agents it came from,
    /// then takes it out of the project.
    fn move_back(self: &Arc<Self>, kit: &Kit, id: Uuid) -> Said<()> {
        let tool = kit.tool(id)?;
        let Some(origin) = &tool.origin else {
            return no("It didn’t come from an agent’s settings.");
        };
        let kept = kit.keys_of(id)?;
        let mut keys = kept.clone();
        keys.retain(|name, _| tool.key_names.contains(name));
        let is_missing = |name: &&String| keys.get(*name).is_none_or(String::is_empty);
        if let Some(name) = tool.key_names.iter().find(is_missing) {
            return no(format!("Its key {name} is missing."));
        }
        let Some(server) = as_own(&origin.name, &tool, &keys) else {
            return no("Aere can’t read what it runs.");
        };
        let all = self.shared_agents();
        let mut to = Vec::new();
        for id in &origin.agents {
            let agent = all.iter().find(|agent| agent.id().as_str() == id);
            let name = crate::forks::harness_display(&HarnessId(id.clone()));
            let servers = agent.map(|agent| (agent, agent.servers()));
            let (agent, servers) = match servers {
                Some((agent, Ok(Some(servers)))) => (agent, servers),
                Some((_, Err(_))) => {
                    return no(format!("Aere couldn’t read {name}’s settings."));
                }
                None | Some((_, Ok(None))) => {
                    return no(format!("{name} isn’t on this computer any more."));
                }
            };
            if server.is_filled_in() {
                return no(format!(
                    "{name} would fill in part of it (like ${{TOKEN}})."
                ));
            }
            match servers.into_iter().find(|own| own.name == origin.name) {
                None => to.push(agent.clone()),
                // (The very same one: an earlier try put it back.)
                Some(own) if own.runs_the_same(&server) && own.is_on => {}
                Some(_) => return no(format!("{name} already has another {}.", origin.name)),
            }
        }

        // All or none, also of what the one that failed may have written.
        let undone = |why: Refusal, all: &[Agent]| {
            let is_stuck = |agent: &&Agent| {
                if let Ok(Some(own)) = agent.server(&server.name)
                    && own.runs_the_same(&server)
                {
                    // (What its settings say counts.)
                    _ = agent.remove(&own);
                }
                // The name was free: whatever has it now is half of this one,
                // or somebody else's, who is to look at it.
                !matches!(agent.server(&server.name), Ok(None))
            };
            let stuck: Vec<Agent> = all.iter().filter(is_stuck).cloned().collect();
            no(match stuck.is_empty() {
                true => why.0,
                false => {
                    let (agents, name) = (names_of(&stuck), &server.name);
                    format!("{} Look for {name} in the settings of {agents}.", why.0)
                }
            })
        };
        for (at, agent) in to.iter().enumerate() {
            if let Err(why) = put_in(agent, &server) {
                return undone(why, &to[..=at]);
            }
        }
        let sign_in = match kit.give_back(&tool, &kept) {
            Ok(sign_in) => sign_in,
            Err(why) => match kit.has_tool(id) {
                Ok(true) => return undone(why, &to),
                // (Taken out meanwhile, or only a key of it stayed.)
                Ok(false) => {
                    tracing::warn!(%why, "a tool that moved back leaves something");
                    None
                }
                // Rather in both places than in none.
                Err(_) => {
                    let all = origin.agents.iter().map(|id| HarnessId(id.clone()));
                    let all: Vec<_> = all.map(|id| crate::forks::harness_display(&id)).collect();
                    return no(format!(
                        "{} again, but it couldn’t be taken out of the project: {}",
                        match &all[..] {
                            [one] => format!("{one} has it"),
                            all => format!("{} have it", names(all)),
                        },
                        why.0
                    ));
                }
            },
        };
        if let Some(gone) = sign_in {
            self.end_sign_in(&gone);
        }
        Ok(())
    }
}

/// Into the agent's own settings, which say whether it is there.
pub(crate) fn put_in(agent: &Agent, server: &OwnServer) -> Said<()> {
    let added = agent.add(server);
    let now = agent.server(&server.name);
    if matches!(&now, Ok(Some(own)) if own.runs_the_same(server)) {
        return Ok(());
    }
    no(match (added, now) {
        (Err(err), _) => sentence(&err, server),
        (Ok(()), Err(_)) => format!("Aere couldn’t read {}’s settings.", agent.name()),
        (Ok(()), Ok(_)) => format!("{} didn’t keep it.", agent.name()),
    })
}
