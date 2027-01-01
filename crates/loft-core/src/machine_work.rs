// Added for Aere Agents.
//! Agents work on the person's other machines with `ssh` (`docs/agents-on-other-machines.md`): who may, the question in the chat, and one
//! `ssh` at a time. `aere-ssh` in the folder that is first on agents' `PATH` is the system's `ssh` with a file of ours that knows these
//! machines; nothing of the person's own `ssh` or of an agent's settings is changed. Each `ssh` comes here through `aere-agentsd machine
//! <id>`, which shows its session's key, so it is known whose chat it is.
//!
//! A yes is to all that the person's account can do there, so it is asked for in every mode, full access too. The one for a chat is kept in
//! memory only and goes with the engine, or with another agent in the chat. Never, on either side, takes back all of them.
//!
//! The lines between the machines are the door's ([`MachineLines`]).

use crate::agent_limits::{one_line, quoted};
use crate::thread::ThreadCmd;
use crate::{AgentPass, Core, CoreResult, internal, lock};
use aere_ssh::{Named, Opening, Rule, SshKey, WorkHere, files};
use loft_protocol::{
    DecisionKind, ErrorBody, ErrorCode, MachineRule, MayWork, ON_MACHINE, OnMachine, RequestId,
    Response, ThreadId,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{oneshot, watch};

/// How long an `ssh` waits for the person before it says that they haven't answered. Agents give a command about two minutes.
const PATIENCE: Duration = Duration::from_secs(90);
/// How long the other machine may take to answer.
const ANSWER_TIME: Duration = Duration::from_secs(20);
/// So much of its command stands on the card.
const COMMAND: usize = 600;
/// So much of a machine's name is said, with what tells it from another one of that name.
const NAME: usize = 90;
/// The most names in the line for agents.
const NAMED: usize = 5;
/// The one thing here that is a harness's own: Codex's words for a run outside its sandbox. With general words it gave up at
/// the sandbox. Should Codex call it something else, they do nothing.
const CODEX_SANDBOX: &str =
    "In Codex that takes sandbox_permissions require_escalated and a justification.";
/// As agents call it.
pub(crate) const PROGRAM: &str = "aere-ssh";

type Soon<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// The bytes of one `ssh` and the `sshd` there.
pub trait Line: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Line for T {}

/// Another machine of the person's, as the door knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MachineThere {
    /// Its key.
    pub id: String,
    pub name: String,
    /// What it called itself when the person let it in, if it calls itself otherwise since.
    pub old_name: Option<String>,
    /// Another number than before: a person said yes to the connection once more, so that no yes from before counts.
    pub let_in: u64,
    /// There is a line to it, and it has said what it lets this machine do.
    pub is_here: bool,
    /// What it says about agents that work on it. `None`: it can't be reached now, or they can't ([`Self::is_here`]).
    pub work: Option<WorkHere>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoWay {
    /// That machine lets no agents in.
    NotAllowed,
    /// It is there, but has no `sshd` or an older Aere.
    Unable,
    /// It can't be reached, or didn't open one.
    Lost,
}

/// The ways to the other machines.
pub trait MachineLines: Send + Sync {
    /// Those that agents could work on, reached or not. Asked with a lock held: it waits for nothing.
    fn machines(&self) -> Vec<MachineThere>;
    /// What that machine says now. Makes a line to it where there is none.
    fn reach<'a>(&'a self, id: &'a str) -> Soon<'a, Result<WorkHere, NoWay>>;
    /// There once its `sshd` has spoken.
    fn open<'a>(&'a self, id: &'a str, opening: Opening) -> Soon<'a, Result<Box<dyn Line>, NoWay>>;
}

/// One `ssh` under way. Dropped, it is over.
pub struct MachineRun {
    pub line: Box<dyn Line>,
    /// Resolves when the person doesn't want it any more, whatever it says.
    pub stopped: oneshot::Receiver<()>,
    pub over: RunOver,
}

/// Dropped, that run is over.
pub struct RunOver {
    core: Weak<Core>,
    run: u64,
}

impl Drop for RunOver {
    fn drop(&mut self) {
        if let Some(core) = self.core.upgrade() {
            core.machine_run_over(self.run);
        }
    }
}

/// [`Core::works_here`].
pub struct WorksHere(Arc<Core>);

impl Drop for WorksHere {
    fn drop(&mut self) {
        self.0
            .machine_work
            .runs_here
            .fetch_sub(1, Ordering::Relaxed);
    }
}

/// `<private>/machine-work.json`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Kept {
    /// The agents of the others, on this machine.
    here: Rule,
    machines: BTreeMap<String, KeptMachine>,
    /// For a machine nothing is kept of.
    #[serde(skip)]
    others: Rule,
    /// It couldn't be written down as it is.
    #[serde(skip)]
    is_unsaved: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct KeptMachine {
    rule: Rule,
    alias: Option<String>,
    /// The account there, as it last said, while it lets agents in.
    user: Option<String>,
}

impl Kept {
    /// One that can't be read may have said Never.
    fn read(file: Option<&Path>) -> Self {
        let shut = || Self {
            here: Rule::Never,
            others: Rule::Never,
            ..Self::default()
        };
        match file.map(std::fs::read) {
            Some(Ok(json)) => serde_json::from_slice(&json).unwrap_or_else(|_| shut()),
            Some(Err(err)) if err.kind() != std::io::ErrorKind::NotFound => shut(),
            _ => Self::default(),
        }
    }

    fn rule(&self, id: &str) -> Rule {
        self.machines.get(id).map_or(self.others, |one| one.rule)
    }

    fn of(&mut self, id: &str) -> &mut KeptMachine {
        let rule = self.others;
        self.machines
            .entry(id.to_owned())
            .or_insert_with(|| KeptMachine {
                rule,
                ..KeptMachine::default()
            })
    }
}

type Where = (ThreadId, String);

struct Running {
    run: u64,
    place: Where,
    /// Dropped, it ends.
    _stop: oneshot::Sender<()>,
}

struct State {
    lines: Option<Arc<dyn MachineLines>>,
    kept: Option<Kept>,
    /// The chats that were let on a machine. Never written down: a file any program could write is no yes.
    allowed: HashSet<Where>,
    /// Those that went there without a question, by Always.
    used: HashSet<Where>,
    /// "Stop Working There": Always doesn't let this chat on again by itself.
    stopped: HashSet<Where>,
    /// A no stands until the person writes there again.
    refused: HashSet<Where>,
    /// Who waits for an answer.
    waiting: HashMap<Where, watch::Sender<Option<bool>>>,
    running: Vec<Running>,
    last_run: u64,
    /// Whose each name is or was since the engine started. A chat with a yes for one machine must not reach another one by the name it knows.
    given: HashMap<String, String>,
    /// [`MachineThere::let_in`] of each, as it was looked at last.
    let_in: HashMap<String, u64>,
    /// What stands in the file for `ssh`.
    written: Option<String>,
    has_looked: bool,
}

/// What an `ssh` is told in place of a line, on its own error output: what is so, and nothing to do about it.
type Told = String;

pub(crate) struct MachineWork {
    state: Mutex<State>,
    /// `ssh` signs in with it. It lets nobody in by itself: the `sshd` for it is reached only through the engines.
    key: SshKey,
    /// The rule for this machine may be another one now.
    here_changed: watch::Sender<()>,
    /// Any rule may be, or what a machine says of itself.
    changed: watch::Sender<()>,
    /// So many `ssh` of other machines' agents run here.
    runs_here: AtomicUsize,
    /// Whoever's account this is.
    account: OnceLock<String>,
    patience: Mutex<Duration>,
}

impl Default for MachineWork {
    fn default() -> Self {
        Self {
            state: Mutex::new(State {
                lines: None,
                kept: None,
                allowed: HashSet::new(),
                used: HashSet::new(),
                stopped: HashSet::new(),
                refused: HashSet::new(),
                waiting: HashMap::new(),
                running: Vec::new(),
                last_run: 0,
                given: HashMap::new(),
                let_in: HashMap::new(),
                written: None,
                has_looked: false,
            }),
            here_changed: watch::Sender::new(()),
            changed: watch::Sender::new(()),
            runs_here: AtomicUsize::new(0),
            account: OnceLock::new(),
            key: SshKey::new(),
            patience: Mutex::new(PATIENCE),
        }
    }
}

/// A machine an agent may be let on.
#[derive(Debug, Clone)]
struct Place {
    id: String,
    /// What tells it from another one of that name stands with it.
    name: String,
    /// [`MachineThere::old_name`]
    old_name: Option<String>,
    rule: Rule,
}

impl State {
    fn machines(&self) -> Vec<MachineThere> {
        self.lines
            .as_ref()
            .map_or_else(Vec::new, |lines| lines.machines())
    }

    fn is_let_in_anew(&self, one: &MachineThere) -> bool {
        self.let_in.get(&one.id).copied().unwrap_or(0) != one.let_in
    }

    /// `None`: it isn't one of the person's any more.
    fn place(&self, id: &str) -> Option<Place> {
        let machines = self.machines();
        // (One that was let in anew only once the yeses from before are gone.)
        let one = (machines.iter()).find(|one| one.id == id && !self.is_let_in_anew(one))?;
        let kept = self.kept.as_ref()?;
        let here = kept.rule(id);
        Some(Place {
            id: one.id.clone(),
            name: shown(one, &machines, kept),
            old_name: one.old_name.clone(),
            rule: (one.work.as_ref()).map_or(here, |work| Rule::both(work.rule, here)),
        })
    }

    /// The machines a chat works on, or may.
    fn of(&self, thread: &ThreadId) -> Vec<OnMachine> {
        let running = self.running.iter().map(|one| &one.place);
        let ids: HashSet<&str> = (self.allowed.iter().chain(&self.used).chain(running))
            .filter(|(chat, _)| chat == thread)
            .map(|(_, id)| id.as_str())
            .collect();
        let (machines, Some(kept)) = (self.machines(), self.kept.as_ref()) else {
            return Vec::new();
        };
        machines
            .iter()
            .filter(|one| ids.contains(one.id.as_str()))
            .map(|one| OnMachine {
                id: one.id.clone(),
                name: shown(one, &machines, kept),
            })
            .collect()
    }

    fn chats(&self) -> HashSet<ThreadId> {
        let running = self.running.iter().map(|one| &one.place);
        (self.allowed.iter().chain(&self.used).chain(running))
            .map(|(chat, _)| chat.clone())
            .collect()
    }
}

/// Its name, and what tells it from another one of that name.
fn shown(one: &MachineThere, all: &[MachineThere], kept: &Kept) -> String {
    let name = one_line(&one.name, 60);
    let same = |other: &&MachineThere| other.name.to_lowercase() == one.name.to_lowercase();
    let alias = kept.machines.get(&one.id).and_then(|m| m.alias.as_ref());
    match alias {
        Some(alias) if all.iter().filter(same).count() > 1 => format!("{name} ({alias})"),
        _ => name,
    }
}

// What an agent hears. A name is what the other machine calls itself, so it stands in quotes.

fn not_let(name: &str) -> Told {
    let name = quoted(name, NAME);
    format!("The person doesn\u{2019}t let agents work on {name}.")
}

fn said_no(name: &str) -> Told {
    let name = quoted(name, NAME);
    format!("The person said no to this chat working on {name}.")
}

fn said_yes(name: &str) -> Told {
    let name = quoted(name, NAME);
    format!("The person said yes: this chat may work on {name}.")
}

fn away(name: &str) -> Told {
    let name = quoted(name, NAME);
    format!("{name} isn\u{2019}t connected to this computer right now.")
}

fn unable(name: &str) -> Told {
    let name = quoted(name, NAME);
    format!(
        "{name} is connected, but agents can\u{2019}t work on it: it has no ssh server, or an older Aere."
    )
}

fn stopped(name: &str) -> Told {
    let name = quoted(name, NAME);
    format!("The person stopped this chat\u{2019}s work on {name}.")
}

fn rule_of(may: MayWork) -> Rule {
    match may {
        MayWork::Ask => Rule::Ask,
        MayWork::Always => Rule::Always,
        MayWork::Never => Rule::Never,
    }
}

fn may_of(rule: Rule) -> MayWork {
    match rule {
        Rule::Ask => MayWork::Ask,
        Rule::Always => MayWork::Always,
        Rule::Never => MayWork::Never,
    }
}

/// The question's `detail`.
fn card(on: &OnMachine, old_name: Option<&str>, command: Option<&str>) -> serde_json::Value {
    let mut reason = "Commands there run as you, without asking.".to_owned();
    // (A machine could take another one's name just before it is asked about.)
    if let Some(name) = old_name {
        reason = format!("{reason}\nIt used to be called {}.", quoted(name, NAME));
    }
    if let Some(command) = command.map(|text| one_line(text, COMMAND)) {
        reason = format!("{reason}\nThe first one: {command}");
    }
    serde_json::json!({
        ON_MACHINE: on,
        "ask": question(&on.name),
        "decision_reason": reason,
        // (So the yes that lasts is called.)
        "always": true,
        "covers": format!("{} for every chat on this computer, until you change it in Settings", on.name),
    })
}

fn question(name: &str) -> String {
    format!("Let this chat work on {name}?")
}

impl Core {
    fn machine_work_file(&self) -> Option<PathBuf> {
        let private = self.opts().paths.as_ref()?.private_dir();
        Some(private.join("machine-work.json"))
    }

    fn machine_state(&self) -> std::sync::MutexGuard<'_, State> {
        let mut state = lock(&self.machine_work.state);
        if state.kept.is_none() {
            state.kept = Some(Kept::read(self.machine_work_file().as_deref()));
        }
        state
    }

    /// Change what is kept. What can't be written down holds until the engine stops, and whoever changed it hears so.
    fn keep_machine_work(
        &self,
        state: &mut State,
        change: impl FnOnce(&mut Kept),
    ) -> CoreResult<()> {
        let Some(kept) = &mut state.kept else {
            return Ok(());
        };
        let before = kept.clone();
        change(kept);
        let is_new = kept.is_unsaved || *kept != before;
        let Some(file) = self.machine_work_file().filter(|_| is_new) else {
            return Ok(());
        };
        let json = serde_json::to_vec_pretty(kept).map_err(internal)?;
        let saved = loft_config::replace_private(&file, &json).map_err(internal);
        kept.is_unsaved = saved.is_err();
        saved
    }

    /// The door has its lines, from now on.
    pub fn set_machine_lines(self: &Arc<Self>, lines: Arc<dyn MachineLines>) {
        lock(&self.machine_work.state).lines = Some(lines);
        self.machines_changed();
    }

    /// Something about the other machines, or about who may, is another now. Never called while whoever has the lines holds a lock of theirs.
    pub fn machines_changed(self: &Arc<Self>) {
        let mut state = self.machine_state();
        let machines = state.machines();
        let anew: HashSet<String> = (machines.iter().filter(|one| state.is_let_in_anew(one)))
            .map(|one| one.id.clone())
            .collect();
        self.name_machines(&mut state, &machines, &anew);
        (state.let_in).extend(machines.iter().map(|one| (one.id.clone(), one.let_in)));
        let ended = Self::take_back_machines(&mut state, &machines, &anew);
        self.write_for_ssh(&mut state, &machines);
        let mut chats = state.chats();
        chats.extend(ended.iter().map(|(chat, _)| chat.clone()));
        // (Before the door knows its machines none is there, and none was: that says nothing.)
        let ids = state
            .given
            .values()
            .chain(machines.iter().map(|one| &one.id));
        let rules: HashMap<String, Option<Rule>> = ids
            .map(|id| (id.clone(), state.place(id).map(|place| place.rule)))
            .collect();
        drop(state);
        self.show_machines(chats);
        self.settle_questions(&rules);
        self.machine_work.changed.send_replace(());
    }

    /// Where nobody may go any more nothing is left to answer, and where all may go it is answered. `rules`: `None` for a machine that isn't
    /// the person's any more.
    fn settle_questions(self: &Arc<Self>, rules: &HashMap<String, Option<Rule>>) {
        if rules.values().all(|rule| *rule == Some(Rule::Ask)) {
            return;
        }
        let open = self.with_store(|s| s.open_requests()).unwrap_or_default();
        for request in open {
            let Some(on) = request.on_machine() else {
                continue;
            };
            let settle = match rules.get(&on.id) {
                Some(None | Some(Rule::Never)) => ThreadCmd::WithdrawMachine { id: Some(on.id) },
                Some(Some(Rule::Always)) => ThreadCmd::MachineIsAllowed { on },
                _ => continue,
            };
            if let Ok(handle) = self.thread_handle(&request.thread_id) {
                let _ = handle.send(settle);
            }
        }
    }

    /// The person lets every chat work there now. Whether this one goes there by that, and what its agent is told if no `ssh` waits.
    pub(crate) fn machine_is_allowed(
        self: &Arc<Self>,
        thread: &ThreadId,
        on: &OnMachine,
    ) -> Option<Option<String>> {
        let there: Where = (thread.clone(), on.id.clone());
        let is_heard = {
            let mut state = self.machine_state();
            let is_always = (state.place(&on.id)).is_some_and(|place| place.rule == Rule::Always);
            // (One that was told to stop there has a question of its own.)
            if !is_always || state.stopped.contains(&there) {
                return None;
            }
            let waits = state.waiting.remove(&there);
            state.used.insert(there);
            waits.is_some_and(|waits| waits.send(Some(true)).is_ok())
        };
        self.show_machines([thread.clone()].into());
        Some((!is_heard).then(|| said_yes(&on.name)))
    }

    /// Which account it is there, and by which name each goes.
    /// `anew`: those that a person let in once more.
    fn name_machines(&self, state: &mut State, machines: &[MachineThere], anew: &HashSet<String>) {
        let Some(kept) = &state.kept else { return };
        let named: Vec<Named> = machines
            .iter()
            .map(|one| Named {
                id: one.id.clone(),
                name: one.name.clone(),
                kept: kept.machines.get(&one.id).and_then(|m| m.alias.clone()),
            })
            .collect();
        let aliases = aere_ssh::aliases(&named, &state.given);
        for (id, alias) in &aliases {
            state.given.insert(alias.clone(), id.clone());
        }
        // Taken out by the person: a yes from before is none for the day it is connected again. A Never stays.
        let is_gone = |id: &String| {
            let mut given = state.given.values();
            anew.contains(id)
                || given.any(|known| known == id) && !machines.iter().any(|one| one.id == *id)
        };
        let gone: Vec<String> = (kept.machines.keys().filter(|id| is_gone(id)).cloned()).collect();
        let kept = self.keep_machine_work(state, |kept| {
            for id in &gone {
                if kept.rule(id) != Rule::Never {
                    kept.machines.remove(id);
                }
            }
            for one in machines {
                let its = kept.of(&one.id);
                its.alias = aliases.get(&one.id).cloned();
                match &one.work {
                    Some(work) => its.user = (work.rule != Rule::Never).then(|| work.user.clone()),
                    None if one.is_here => its.user = None,
                    None => {}
                }
            }
        });
        if let Err(err) = kept {
            tracing::warn!(err = %err.message, "keep the names of the other machines");
        }
    }

    /// Never, here or there, ends what runs and every yes from before, also one that is only being asked for. (That a line is gone ends
    /// what is on it by itself, and takes no yes back.)
    fn take_back_machines(
        state: &mut State,
        machines: &[MachineThere],
        anew: &HashSet<String>,
    ) -> Vec<Where> {
        let mut rules = HashMap::new();
        for one in machines {
            let Some(place) = state.place(&one.id) else {
                continue;
            };
            rules.insert(one.id.clone(), (place.rule, one.work.is_some()));
        }
        let is_over = |id: &str| {
            anew.contains(id) || rules.get(id).is_none_or(|(rule, _)| *rule == Rule::Never)
        };
        // What went by Always goes with it. (An away machine may still say it.)
        let is_always = |id: &str| match rules.get(id) {
            Some((rule, is_known)) => *rule == Rule::Always || !is_known,
            None => false,
        };
        let mut ended: Vec<Where> = Vec::new();
        let out = |(_, id): &Where| is_over(id);
        ended.extend(state.allowed.extract_if(out));
        let out = |(_, id): &Where| is_over(id) || !is_always(id);
        ended.extend(state.used.extract_if(out));
        let allowed = &state.allowed;
        let out = |one: &mut Running| {
            let (_, id) = &one.place;
            is_over(id) || !is_always(id) && !allowed.contains(&one.place)
        };
        ended.extend(state.running.extract_if(.., out).map(|one| one.place));
        // Dropped, whoever waits hears that it is over.
        state.waiting.retain(|(_, id), _| !is_over(id));
        ended
    }

    // MARK: What `ssh` reads

    fn write_for_ssh(&self, state: &mut State, machines: &[MachineThere]) {
        if !cfg!(unix) {
            return;
        }
        let (Some(bridge), Some(kept)) = (self.opts().mcp_bridge.as_ref(), &state.kept) else {
            return;
        };
        if !state.has_looked {
            self.take_earlier_machines_skill();
        }
        let known = known(machines, kept);
        let folder = bridge.home.join("run").join(PROGRAM);
        let (config, key) = (folder.join("config"), folder.join("key"));
        let program = bridge.bin_dir().join(PROGRAM);
        let text = |path: &Path| path.to_string_lossy().into_owned();
        let exe = text(&bridge.exe);
        let texts = (!known.is_empty())
            .then(|| {
                let env = self.env();
                let path = env.get("PATH").map_or("/usr/bin", String::as_str);
                let ssh = loft_config::which("ssh", path)?;
                let says = files::client(&known, &exe, &text(&bridge.home), &text(&key))?;
                Some((says, files::program(&text(&ssh), &text(&config))?))
            })
            .flatten();
        let Some((says, runs)) = texts else {
            // (What an engine from before left there, too.)
            if state.written.take().is_some() || !state.has_looked {
                let _ = std::fs::remove_file(&program);
                let _ = std::fs::remove_dir_all(&folder);
                self.take_machines_skill();
            }
            state.has_looked = true;
            return;
        };
        state.has_looked = true;
        let are_there = [&program, &config, &key].iter().all(|file| file.is_file());
        if are_there && state.written.as_ref() == Some(&says) {
            return;
        }
        let write = || {
            loft_config::private_dir(&folder)?;
            loft_config::replace_private(&key, self.machine_work.key.private_file().as_bytes())?;
            loft_config::replace_private(&config, says.as_bytes())?;
            std::fs::create_dir_all(bridge.bin_dir())?;
            crate::write_executable(&program, &runs)
        };
        state.written = write()
            .inspect_err(|err| tracing::warn!(%err, "couldn't write agents' ssh"))
            .is_ok()
            .then_some(says);
    }

    /// For the end of what agents are told, only where there is such a machine: which there are. It stays the same while one is away.
    pub(crate) fn machines_line(&self) -> Option<String> {
        let state = self.machine_state();
        state.written.as_ref()?;
        let known = known(&state.machines(), state.kept.as_ref()?);
        let names: Vec<&str> = known.iter().map(|one| one.alias.as_str()).collect();
        let first = names.first()?;
        let more = match names.len().saturating_sub(NAMED) {
            0 => String::new(),
            more => format!(" and {more} more"),
        };
        Some(format!(
            "The person\u{2019}s other machines, by ssh: {}{more}. For example `{PROGRAM} {first} \"command\"`; scp -S and rsync -e take \
             {PROGRAM} too. A command sandbox keeps it from reaching Aere: it works outside of one.",
            names[..names.len().min(NAMED)].join(", ")
        ))
    }

    /// [`Self::machines_line`] for Codex, which shows its model what our tools come with only once that has looked for tools. So it has this in
    /// its own instructions, with where its commands run: with a skill instead, its small model took this computer for the other one in 3 of 8
    /// chats on the Mac, with this in none of 4.
    ///
    /// With it a hash of their names: what a conversation knows goes by that, as another wording in a newer Aere is no news.
    pub(crate) fn codex_machines(&self) -> Option<(String, String)> {
        let line = self.machines_line()?;
        let mut names = {
            let state = self.machine_state();
            let known = known(&state.machines(), state.kept.as_ref()?);
            known.into_iter().map(|one| one.alias).collect::<Vec<_>>()
        };
        names.sort();
        let line =
            format!("This chat\u{2019}s commands run on this computer. {line} {CODEX_SANDBOX}");
        Some((line, crate::project_context::print_of(&names.join("\n"))))
    }

    // MARK: One `ssh`

    /// What `aere-agentsd machine <id>` waits for. `Err`: why not, for its error output.
    pub async fn work_on_machine(
        self: &Arc<Self>,
        agent: &AgentPass,
        id: &str,
        command: Option<String>,
    ) -> Result<MachineRun, Told> {
        let place = self.reached(id).await?;
        self.ask_for_machine(agent.thread(), &place, command.as_deref())
            .await?;
        // The question may have stood there for long.
        let place = self.reached(id).await?;
        let (stop, mut stopped_now) = oneshot::channel();
        let (lines, run) = {
            let mut state = self.machine_state();
            let there: Where = (agent.thread().clone(), place.id.clone());
            // Taken back in this moment.
            if !state.allowed.contains(&there) && !state.used.contains(&there) {
                return Err(stopped(&place.name));
            }
            let lines = state.lines.clone().ok_or_else(|| away(&place.name))?;
            state.last_run += 1;
            let run = state.last_run;
            state.running.push(Running {
                run,
                place: there,
                _stop: stop,
            });
            (lines, run)
        };
        let over = RunOver {
            core: Arc::downgrade(self),
            run,
        };
        let opening = Opening {
            key: self.machine_work.key.public().line().to_owned(),
        };
        let line = tokio::select! {
            _ = &mut stopped_now => return Err(stopped(&place.name)),
            line = tokio::time::timeout(ANSWER_TIME, lines.open(&place.id, opening)) => line,
        };
        match line {
            Ok(Ok(line)) => Ok(MachineRun {
                line,
                stopped: stopped_now,
                over,
            }),
            Ok(Err(NoWay::NotAllowed)) => Err(not_let(&place.name)),
            Ok(Err(NoWay::Unable)) => Err(unable(&place.name)),
            Ok(Err(NoWay::Lost)) => Err(format!(
                "{} didn\u{2019}t open a connection.",
                quoted(&place.name, NAME)
            )),
            Err(_) => Err(format!(
                "{} didn\u{2019}t answer in time.",
                quoted(&place.name, NAME)
            )),
        }
    }

    /// The machine, as it is now, if agents may work on it at all.
    async fn reached(self: &Arc<Self>, id: &str) -> Result<Place, Told> {
        let gone = || "That machine isn\u{2019}t one of the person\u{2019}s any more.".to_owned();
        let (place, lines) = {
            let state = self.machine_state();
            (
                state.place(id).ok_or_else(gone)?,
                state.lines.clone().ok_or_else(gone)?,
            )
        };
        if place.rule == Rule::Never {
            return Err(not_let(&place.name));
        }
        let there = match tokio::time::timeout(ANSWER_TIME, lines.reach(id)).await {
            Ok(Ok(there)) => there,
            Ok(Err(NoWay::NotAllowed)) => return Err(not_let(&place.name)),
            Ok(Err(NoWay::Unable)) => return Err(unable(&place.name)),
            Ok(Err(NoWay::Lost)) | Err(_) => return Err(away(&place.name)),
        };
        let here = {
            let state = self.machine_state();
            state.kept.as_ref().map_or(Rule::Never, |k| k.rule(id))
        };
        match Rule::both(there.rule, here) {
            Rule::Never => Err(not_let(&place.name)),
            rule => Ok(Place { rule, ..place }),
        }
    }

    fn machine_run_over(self: &Arc<Self>, run: u64) {
        let chat = {
            let mut state = lock(&self.machine_work.state);
            let mut ended = state.running.extract_if(.., |one| one.run == run);
            ended.next().map(|one| one.place.0)
        };
        self.show_machines(chat.into_iter().collect());
    }

    // MARK: The person's yes

    async fn ask_for_machine(
        self: &Arc<Self>,
        thread: &ThreadId,
        place: &Place,
        command: Option<&str>,
    ) -> Result<(), Told> {
        let there: Where = (thread.clone(), place.id.clone());
        let waits = {
            let mut state = self.machine_state();
            if state.allowed.contains(&there) {
                return Ok(());
            }
            if place.rule == Rule::Always && !state.stopped.contains(&there) {
                state.used.insert(there);
                None
            } else if state.refused.contains(&there) {
                return Err(said_no(&place.name));
            } else {
                let waiting = state.waiting.entry(there);
                Some(
                    waiting
                        .or_insert_with(|| watch::Sender::new(None))
                        .subscribe(),
                )
            }
        };
        let Some(mut answer) = waits else {
            self.show_machines([thread.clone()].into());
            return Ok(());
        };
        let on = OnMachine {
            id: place.id.clone(),
            name: place.name.clone(),
        };
        let asked = self.thread_call(thread, |reply| ThreadCmd::AskMachine {
            title: question(&place.name),
            detail: card(&on, place.old_name.as_deref(), command),
            on,
            reply,
        });
        asked.await.map_err(|err| err.message)?;
        let patience = *lock(&self.machine_work.patience);
        let answered = tokio::time::timeout(patience, answer.wait_for(Option::is_some)).await;
        match answered.map(|answered| answered.map(|yes| *yes)) {
            Ok(Ok(Some(true))) => Ok(()),
            Ok(Ok(_)) => Err(said_no(&place.name)),
            Ok(Err(_)) => Err(not_let(&place.name)),
            Err(_) => Err(format!(
                "The person hasn\u{2019}t answered yet whether this chat may work on {}. Their answer will come as a message.",
                quoted(&place.name, NAME)
            )),
        }
    }

    /// Whether a question for it would be one too many: they have answered in this moment.
    pub(crate) fn is_machine_answered(&self, thread: &ThreadId, on: &OnMachine) -> bool {
        let there: Where = (thread.clone(), on.id.clone());
        let state = self.machine_state();
        state.allowed.contains(&there) || state.refused.contains(&there)
    }

    /// Whether this request, which is open, is the question.
    pub(crate) fn asks_for_machine(
        &self,
        thread: &ThreadId,
        request: &RequestId,
    ) -> CoreResult<bool> {
        let open = self.with_store(|s| s.requests(thread))?;
        Ok(open
            .iter()
            .any(|r| r.id == *request && r.on_machine().is_some()))
    }

    /// The person's answer. What the agent is told of it as a message, if no `ssh` waits that hears it.
    pub(crate) fn machine_answered(
        self: &Arc<Self>,
        thread: &ThreadId,
        on: &OnMachine,
        decision: DecisionKind,
    ) -> Option<String> {
        let is_yes = matches!(
            decision,
            DecisionKind::AllowOnce | DecisionKind::AllowSession
        );
        let there: Where = (thread.clone(), on.id.clone());
        let (is_heard, may) = {
            let mut state = self.machine_state();
            // Never may have been said while this was on its way: it wins.
            let may = (state.place(&on.id)).is_some_and(|place| place.rule != Rule::Never);
            if is_yes && may {
                state.allowed.insert(there.clone());
                state.stopped.remove(&there);
                state.refused.remove(&there);
                if decision == DecisionKind::AllowSession {
                    let kept = self.keep_machine_work(&mut state, |kept| {
                        kept.of(&on.id).rule = Rule::Always;
                    });
                    if let Err(err) = kept {
                        // It holds until the engine stops.
                        tracing::warn!(err = %err.message, "keep that agents may always work on a machine");
                    }
                }
            } else if !is_yes {
                // Always, said somewhere else, is no yes to this chat.
                state.refused.insert(there.clone());
                state.stopped.insert(there.clone());
                state.used.remove(&there);
                state.running.retain(|one| one.place != there);
            }
            let waits = state.waiting.remove(&there);
            let says = Some(is_yes && may);
            (waits.is_some_and(|waits| waits.send(says).is_ok()), may)
        };
        self.machines_changed();
        self.show_machines([thread.clone()].into());
        (!is_heard).then(|| match (is_yes, may) {
            (true, true) => said_yes(&on.name),
            (true, false) => not_let(&on.name),
            (false, _) => said_no(&on.name),
        })
    }

    /// They wrote in this chat: what they said no to may be asked again.
    pub(crate) fn person_wrote_of_machines(&self, thread: &ThreadId) {
        let mut state = lock(&self.machine_work.state);
        state.refused.retain(|(chat, _)| chat != thread);
    }

    // MARK: What a chat works on

    /// For the mark in its header.
    fn show_machines(self: &Arc<Self>, chats: HashSet<ThreadId>) {
        for chat in chats {
            // (One that was deleted is gone.)
            if let Ok(handle) = self.thread_handle(&chat) {
                let _ = handle.send(ThreadCmd::OnMachines);
            }
        }
    }

    pub(crate) fn machines_of(&self, thread: &ThreadId) -> Vec<OnMachine> {
        self.machine_state().of(thread)
    }

    /// "Stop Working There": what runs there ends, and the chat asks again.
    pub(crate) fn stop_machine_work(self: &Arc<Self>, thread: &ThreadId, machine: &str) {
        let there: Where = (thread.clone(), machine.to_owned());
        {
            let mut state = self.machine_state();
            state.allowed.remove(&there);
            state.used.remove(&there);
            state.running.retain(|one| one.place != there);
            state.stopped.insert(there);
        }
        self.show_machines([thread.clone()].into());
    }

    /// Another agent goes on in it, which nobody said yes to and which asked nothing. "Stop Working There" holds for it too.
    pub(crate) fn machines_new_agent(self: &Arc<Self>, thread: &ThreadId) {
        let stopped: Vec<Where> = {
            let state = lock(&self.machine_work.state);
            let its = state.stopped.iter().filter(|(chat, _)| chat == thread);
            its.cloned().collect()
        };
        self.end_machine_work(thread);
        lock(&self.machine_work.state).stopped.extend(stopped);
        if let Ok(handle) = self.thread_handle(thread) {
            let _ = handle.send(ThreadCmd::WithdrawMachine { id: None });
            let _ = handle.send(ThreadCmd::OnMachines);
        }
    }

    /// It is deleted or put away.
    pub(crate) fn end_machine_work(&self, thread: &ThreadId) {
        let mut state = lock(&self.machine_work.state);
        let State {
            allowed,
            used,
            stopped,
            refused,
            ..
        } = &mut *state;
        for list in [allowed, used, stopped, refused] {
            list.retain(|(chat, _)| chat != thread);
        }
        state.running.retain(|one| one.place.0 != *thread);
        state.waiting.retain(|(chat, _), _| chat != thread);
    }

    // MARK: Settings

    /// What the others are told about work on this machine. `None`: it can't.
    pub fn machine_work_here(&self) -> Option<WorkHere> {
        let account = &self.machine_work.account;
        let user = match account.get() {
            Some(user) => user.clone(),
            // (A machine can get its `sshd` later.)
            None => {
                let user = aere_ssh::account()?;
                account.get_or_init(|| user).clone()
            }
        };
        let state = self.machine_state();
        let rule = state.kept.as_ref()?.here;
        Some(WorkHere { rule, user })
    }

    /// Whenever [`Self::machine_work_here`] may say something else.
    pub fn machine_work_changes(&self) -> watch::Receiver<()> {
        self.machine_work.here_changed.subscribe()
    }

    /// Whenever [`Self::machine_work`] may say something else.
    pub fn machine_rules_changes(&self) -> watch::Receiver<()> {
        self.machine_work.changed.subscribe()
    }

    /// Something runs here for another machine's agent: as long as this is held.
    pub fn works_here(self: &Arc<Self>) -> WorksHere {
        self.machine_work.runs_here.fetch_add(1, Ordering::Relaxed);
        WorksHere(self.clone())
    }

    pub(crate) fn is_worked_on(&self) -> bool {
        self.machine_work.runs_here.load(Ordering::Relaxed) > 0
    }

    pub(crate) fn machine_work(&self) -> loft_protocol::MachineWork {
        let here = self.machine_work_here().map(|work| may_of(work.rule));
        let state = self.machine_state();
        // (Agents have no `aere-ssh` on Windows.)
        let machines = match cfg!(unix) {
            true => state.machines(),
            false => Vec::new(),
        };
        let Some(kept) = &state.kept else {
            return loft_protocol::MachineWork::default();
        };
        let rules = machines.iter().map(|one| MachineRule {
            id: one.id.clone(),
            name: shown(one, &machines, kept),
            may: may_of(kept.rule(&one.id)),
            is_shut: (one.work.as_ref()).is_some_and(|work| work.rule == Rule::Never),
            is_open: (one.work.as_ref()).is_some_and(|work| work.rule == Rule::Always),
        });
        loft_protocol::MachineWork {
            here,
            machines: rules.collect(),
        }
    }

    pub(crate) fn set_machine_work(
        self: &Arc<Self>,
        machine: Option<&str>,
        may: MayWork,
    ) -> CoreResult<Response> {
        let kept = {
            let mut state = self.machine_state();
            if let Some(id) = machine
                && state.place(id).is_none()
            {
                return Err(ErrorBody::new(
                    ErrorCode::NotFound,
                    "That machine isn\u{2019}t one of yours any more.",
                ));
            }
            self.keep_machine_work(&mut state, |kept| match machine {
                Some(id) => kept.of(id).rule = rule_of(may),
                None => kept.here = rule_of(may),
            })
        };
        if machine.is_none() {
            self.machine_work.here_changed.send_replace(());
        }
        self.machines_changed();
        // What couldn't be written down holds until the engine stops. The person hears so.
        kept?;
        Ok(Response::MachineWork {
            work: self.machine_work(),
        })
    }

    #[cfg(test)]
    pub(crate) fn set_machine_patience(&self, patience: Duration) {
        *lock(&self.machine_work.patience) = patience;
    }
}

/// Those `aere-ssh` knows, also while one is away.
fn known(machines: &[MachineThere], kept: &Kept) -> Vec<files::Machine> {
    let one = |one: &MachineThere| {
        let its = kept.machines.get(&one.id)?;
        (its.rule != Rule::Never).then_some(())?;
        Some(files::Machine {
            id: one.id.clone(),
            alias: its.alias.clone()?,
            user: its.user.clone()?,
        })
    };
    machines.iter().filter_map(one).collect()
}

#[cfg(test)]
#[path = "machine_work_tests.rs"]
pub(crate) mod tests;
