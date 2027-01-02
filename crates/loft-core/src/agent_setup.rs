// Changed for Aere Agents.
//! Setting up an agent that isn't installed, and signing in to one, without
//! a terminal.
//!
//! The person presses a button in the app on this computer; nothing here
//! starts by itself. An agent's own program comes from npm, or from Google,
//! into `<home>/agents/<agent>` (`aere-programs`). Its folder goes at the end of
//! the `PATH` that agents and terminals get ([`Setups::with_own`]), so that
//! it is found wherever an installed one would be, and an installed one
//! comes before it. Signing in and out is the agent's own (`sign_in.rs`,
//! `opencode_accounts.rs`).

use crate::browser_app::Stop;
use crate::opencode_accounts::Service;
use crate::sign_in::{self, Way};
use crate::thread::ThreadCmd;
use crate::{Core, CoreResult, agent_env, harness_config, lock};
use aere_programs::{Computer, Copies, Error, Job, Program, Source, Step};
use loft_protocol::{
    AccountState, AgentAction, AgentSetup, AgentStep, ErrorBody, ErrorCode, HarnessId, Response,
    SecretString,
};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, watch};

/// The agents whose own program can be downloaded.
const KNOWN: [&str; 5] = [
    HarnessId::CLAUDE,
    HarnessId::CODEX,
    HarnessId::ANTIGRAVITY,
    HarnessId::OPENCODE,
    HarnessId::COPILOT,
];
/// How long a program that was just unpacked gets to say its version. A Mac
/// looks through all of it first.
const FIRST_START: Duration = Duration::from_secs(120);
/// No code that a page gives is longer.
const LONGEST_CODE: usize = 4096;
/// How long an agent gets to forget an account.
pub(crate) const SIGN_OUT_WITHIN: Duration = Duration::from_secs(45);

/// What setting up agents needs of this computer.
#[derive(Clone)]
pub struct AgentParts {
    /// The way to them. `None`: nothing is downloaded (tests).
    pub source: Option<Arc<dyn Source>>,
    pub computer: Computer,
    /// How long the person has to sign in.
    pub sign_in_within: Duration,
    /// How long an agent that is signed in from a phone has to name its page.
    pub page_within: Duration,
    /// And how long all of that may take: as long as the agents' codes last.
    pub sign_in_afar_within: Duration,
}

impl Default for AgentParts {
    fn default() -> Self {
        Self {
            source: None,
            computer: Computer::here(),
            sign_in_within: Duration::from_secs(10 * 60),
            page_within: Duration::from_secs(60),
            sign_in_afar_within: Duration::from_secs(15 * 60),
        }
    }
}

pub(crate) struct Setups {
    source: Option<Arc<dyn Source>>,
    copies: HashMap<&'static str, Arc<Copies>>,
    dir: Option<PathBuf>,
    /// What goes on, by agent: one thing for each.
    runs: Mutex<HashMap<HarnessId, Run>>,
    stands: watch::Sender<Vec<AgentSetup>>,
    /// The ways to sign in to OpenCode's services that led nowhere.
    pub failed_ways: Mutex<HashSet<String>>,
    /// The sign-ins whose agents still run, also those that were stopped.
    signing_in: Mutex<tokio::task::JoinSet<()>>,
    /// The login shell's environment, without what [`Self::with_own`] adds.
    login: Mutex<Env>,
}

type Env = Arc<HashMap<String, String>>;

struct Run {
    stop: Arc<Stop>,
    takes: Takes,
}

/// What the person can say to it.
#[derive(Default)]
struct Takes {
    /// The code that the page gave them.
    code: Option<mpsc::Sender<SecretString>>,
    /// The way to sign in that they picked.
    pick: Option<mpsc::Sender<String>>,
}

impl Setups {
    /// `dir`: where the agents' programs go.
    pub fn new(parts: &AgentParts, dir: Option<PathBuf>, login: Env) -> Self {
        let copies: HashMap<_, _> = dir
            .iter()
            .flat_map(|dir| {
                KNOWN.into_iter().filter_map(|agent| {
                    let program = Program::of(agent, parts.computer)?;
                    let copies = Copies::new(dir.join(agent), program);
                    Some((agent, Arc::new(copies)))
                })
            })
            .collect();
        // Only scan on-disk copies when the managed agents folder already exists.
        if !copies.is_empty() && dir.as_ref().is_some_and(|d| d.is_dir()) {
            let all: Vec<_> = copies.values().cloned().collect();
            std::thread::spawn(move || all.iter().for_each(|copies| copies.tidy()));
        }
        Self {
            source: parts.source.clone(),
            copies,
            dir,
            runs: Mutex::default(),
            stands: watch::channel(Vec::new()).0,
            failed_ways: Mutex::default(),
            signing_in: Mutex::default(),
            login: Mutex::new(login),
        }
    }

    /// Whether `program` was downloaded by us.
    pub fn holds(&self, program: &Path) -> bool {
        self.dir
            .as_ref()
            .is_some_and(|dir| program.starts_with(dir))
    }

    /// Whether something goes on that would end with the engine.
    pub fn is_busy(&self) -> bool {
        !lock(&self.runs).is_empty()
    }

    /// Whether `agent` is being set up, or signed in or out.
    pub fn is_at(&self, agent: &HarnessId) -> bool {
        lock(&self.runs).contains_key(agent)
    }

    /// Why `agent`, called `name`, can't be given a key now. Said here and on
    /// a phone.
    pub fn why_no_key(&self, agent: &HarnessId, name: &str) -> Option<String> {
        if !self.is_at(agent) {
            return None;
        }
        let stands = self.stands.borrow();
        let its = stands.iter().find(|one| one.harness == *agent);
        Some(match its.map(|one| &one.step) {
            Some(AgentStep::SigningIn { .. } | AgentStep::Choosing { .. }) => {
                format!("{name} is being signed in right now.")
            }
            _ => format!("{name} is busy right now. Try again in a minute."),
        })
    }

    /// A key does what signing in didn't: that it failed is old news.
    pub fn has_key_now(&self, agent: &HarnessId) {
        let runs = lock(&self.runs);
        let failed = |one: &AgentSetup| {
            let is = matches!(
                one.step,
                AgentStep::Failed {
                    signing_in: true,
                    ..
                }
            );
            one.harness == *agent && is
        };
        let is_old = !runs.contains_key(agent) && self.stands.borrow().iter().any(failed);
        if is_old {
            self.show(agent, None);
        }
    }

    pub fn can_set_up(&self, agent: &HarnessId) -> bool {
        self.source.is_some() && self.copies.contains_key(agent.as_str())
    }

    /// The environment for agents, now that the login shell's is `login`.
    pub fn login(&self, login: Env) -> Env {
        *lock(&self.login) = login;
        self.with_own()
    }

    /// The login shell's environment, with the programs that are here at the
    /// end of its `PATH`.
    pub fn with_own(&self) -> Env {
        let login = lock(&self.login).clone();
        let mut dirs: Vec<String> = self
            .copies
            .values()
            .filter_map(|copies| {
                let program = copies.current()?.program;
                let dir = program.parent()?.to_str()?;
                // It would be two folders.
                (!dir.contains(loft_config::PATH_SEPARATOR)).then(|| dir.to_owned())
            })
            .collect();
        if dirs.is_empty() {
            return login;
        }
        dirs.sort();
        let mut env = HashMap::clone(&login);
        let path = env.entry("PATH".into()).or_default();
        for dir in dirs {
            if !path.is_empty() {
                path.push(loft_config::PATH_SEPARATOR);
            }
            path.push_str(&dir);
        }
        Arc::new(env)
    }

    /// Something new goes on with `agent`. What went on before ends.
    fn begin(&self, agent: &HarnessId, step: AgentStep, takes: Takes) -> Arc<Stop> {
        let stop = Arc::new(Stop::default());
        let run = Run {
            stop: stop.clone(),
            takes,
        };
        let mut runs = lock(&self.runs);
        if let Some(before) = runs.insert(agent.clone(), run) {
            before.stop.stop();
        }
        self.show(agent, Some(step));
        stop
    }

    /// The same, unless something goes on with it already.
    pub fn begin_if_free(&self, agent: &HarnessId, step: AgentStep) -> Option<Arc<Stop>> {
        let mut runs = lock(&self.runs);
        if runs.contains_key(agent) {
            return None;
        }
        let stop = Arc::new(Stop::default());
        let run = Run {
            stop: stop.clone(),
            takes: Takes::default(),
        };
        runs.insert(agent.clone(), run);
        self.show(agent, Some(step));
        Some(stop)
    }

    /// `runs` is held, so that what is shown is of the run that is there.
    fn show(&self, agent: &HarnessId, step: Option<AgentStep>) {
        self.stands.send_if_modified(|all| {
            let at = all.iter().position(|one| one.harness == *agent);
            match (at, step) {
                (Some(at), Some(step)) => {
                    let changed = !looks_like(&all[at].step, &step);
                    all[at].step = step;
                    return changed;
                }
                (Some(at), None) => drop(all.remove(at)),
                (None, Some(step)) => all.push(AgentSetup {
                    harness: agent.clone(),
                    step,
                }),
                (None, None) => return false,
            }
            true
        });
    }

    fn say(&self, agent: &HarnessId, stop: &Arc<Stop>, step: AgentStep) {
        let runs = lock(&self.runs);
        if runs
            .get(agent)
            .is_some_and(|on| Arc::ptr_eq(&on.stop, stop))
        {
            self.show(agent, Some(step));
        }
    }

    /// `failed`: why, as the person reads it.
    pub fn ended(&self, agent: &HarnessId, stop: &Arc<Stop>, failed: Option<AgentStep>) {
        let mut runs = lock(&self.runs);
        // Not one that began since, or that the person has stopped.
        if runs
            .get(agent)
            .is_some_and(|on| Arc::ptr_eq(&on.stop, stop))
        {
            runs.remove(agent);
            self.show(agent, failed);
        }
    }

    /// Stop all of it. What is given back is over once no agent runs any more
    /// that somebody would sign in with.
    pub fn shutdown(&self) -> tokio::task::JoinSet<()> {
        for (_, run) in lock(&self.runs).drain() {
            run.stop.stop();
        }
        std::mem::take(&mut *lock(&self.signing_in))
    }

    fn cancel(&self, agent: &HarnessId) {
        let mut runs = lock(&self.runs);
        if let Some(run) = runs.remove(agent) {
            run.stop.stop();
        }
        self.show(agent, None);
    }
}

/// Whether the person sees no difference: a download says how far it is
/// several hundred times.
fn looks_like(before: &AgentStep, now: &AgentStep) -> bool {
    let percent = |step: &AgentStep| match *step {
        AgentStep::Downloading { done, total } if total > 0 => Some(done * 100 / total),
        _ => None,
    };
    before == now || percent(before).is_some_and(|before| Some(before) == percent(now))
}

impl Core {
    /// The agents that are being set up, as it changes.
    pub fn agent_setups(&self) -> watch::Receiver<Vec<AgentSetup>> {
        self.setups.stands.subscribe()
    }

    /// `Request::SetUpAgent`.
    pub(crate) async fn set_up_agent(
        self: &Arc<Self>,
        agent: &HarnessId,
        action: AgentAction,
    ) -> CoreResult<Response> {
        let refused = |why: &str| ErrorBody::new(ErrorCode::Conflict, why);
        match action {
            AgentAction::SetUp => {
                self.env_async().await;
                if self
                    .harness_bin(agent)
                    .is_ok_and(|program| !self.setups.holds(&program))
                {
                    // (Since somebody looked.)
                    self.forget_agent(agent);
                    return Err(refused("It is installed already."));
                }
                self.download_agent(agent)?;
            }
            AgentAction::Remove => {
                if self.is_at_work(agent)? {
                    return Err(refused("It is at work in a chat."));
                }
                let Some(copies) = self.setups.copies.get(agent.as_str()).cloned() else {
                    return Ok(Response::Ok);
                };
                self.setups.cancel(agent);
                // What has nothing to do still runs from there.
                self.rest_all(agent).await;
                let removed = tokio::task::spawn_blocking(move || copies.remove())
                    .await
                    .map_err(crate::internal)?;
                self.programs_changed(agent);
                removed.map_err(|err| crate::internal(format!("It couldn't be deleted: {err}")))?;
            }
            AgentAction::SignIn { from_elsewhere } => {
                self.sign_in_agent(agent, from_elsewhere).await?;
            }
            AgentAction::Code { code } => {
                let typed = code.expose().trim();
                if typed.is_empty()
                    || typed.len() > LONGEST_CODE
                    || typed.contains(char::is_control)
                {
                    return Err(ErrorBody::new(ErrorCode::BadRequest, "That isn't a code."));
                }
                let runs = lock(&self.setups.runs);
                let to = runs.get(agent).and_then(|run| run.takes.code.as_ref());
                to.and_then(|to| to.try_send(SecretString::new(typed)).ok())
                    .ok_or_else(|| refused("Nobody is signing in any more."))?;
            }
            AgentAction::Pick { way } => {
                let runs = lock(&self.setups.runs);
                let to = runs.get(agent).and_then(|run| run.takes.pick.as_ref());
                to.and_then(|to| to.try_send(way).ok())
                    .ok_or_else(|| refused("Nobody is signing in any more."))?;
            }
            AgentAction::SignOut { account } => self.sign_out_agent(agent, account).await?,
            AgentAction::Cancel => self.setups.cancel(agent),
        }
        Ok(Response::Ok)
    }

    /// Whether a chat with `agent` has something under way.
    fn is_at_work(&self, agent: &HarnessId) -> CoreResult<bool> {
        self.with_store(|s| {
            let running = s.running_turns()?;
            Ok(s.threads()?.iter().any(|thread| {
                thread.harness == *agent
                    && (running.iter().any(|turn| turn.thread_id == thread.id)
                        || !thread.waiting_on.is_empty())
            }))
        })
    }

    /// End the processes of `agent` that have nothing to do, now. The next
    /// message starts one again.
    pub(crate) async fn rest_all(&self, agent: &HarnessId) {
        let threads: Vec<_> = lock(&self.threads).values().cloned().collect();
        let mut waits = Vec::new();
        for thread in threads {
            let (done, over) = tokio::sync::oneshot::channel();
            let agent = agent.clone();
            if thread.send(ThreadCmd::Rest { agent, done }).is_ok() {
                waits.push(over);
            }
        }
        for over in waits {
            let _ = over.await;
        }
    }

    /// Programs came or went: where agents are looked for changes, and
    /// what was known of this one is no longer true.
    fn programs_changed(&self, agent: &HarnessId) {
        *self.env.write().unwrap_or_else(|e| e.into_inner()) = self.setups.with_own();
        self.forget_agent(agent);
    }

    /// Fetch the newest version of `agent`'s program, unless it is being
    /// fetched. Gives what stops that.
    pub(crate) fn download_agent(self: &Arc<Self>, agent: &HarnessId) -> CoreResult<Arc<Stop>> {
        let setups = &self.setups;
        let (Some(source), Some(copies)) = (
            setups.source.clone(),
            setups.copies.get(agent.as_str()).cloned(),
        ) else {
            return Err(ErrorBody::new(
                ErrorCode::Unsupported,
                "It can't be downloaded for this computer.",
            ));
        };
        let is_on = setups.stands.borrow().iter().any(|one| {
            one.harness == *agent
                && matches!(
                    one.step,
                    AgentStep::Downloading { .. } | AgentStep::Unpacking | AgentStep::Starting
                )
        });
        let on = || lock(&setups.runs).get(agent).map(|run| run.stop.clone());
        if let Some(on) = is_on.then(on).flatten() {
            return Ok(on);
        }
        let stop = setups.begin(
            agent,
            AgentStep::Downloading { done: 0, total: 0 },
            Takes::default(),
        );
        let (core, runtime) = (self.clone(), tokio::runtime::Handle::current());
        let (of, stopped) = (agent.clone(), stop.clone());
        // A thread of its own: the daemon doesn't wait for it to end.
        let started = std::thread::Builder::new()
            .name("agent-setup".into())
            .spawn(move || {
                let done = core.fetch_agent(&of, &copies, &*source, &stopped, &runtime);
                core.agent_fetched(&of, &stopped, done);
            });
        if let Err(err) = started {
            self.agent_fetched(agent, &stop, Err(err.into()));
        }
        Ok(stop)
    }

    fn fetch_agent(
        &self,
        agent: &HarnessId,
        copies: &Copies,
        source: &dyn Source,
        stop: &Arc<Stop>,
        runtime: &tokio::runtime::Handle,
    ) -> Result<aere_programs::Copy, Error> {
        let env = agent_env(&self.env(), &harness_config(&self.config(), agent));
        copies.set_up(&Job {
            source,
            stop: stop.flag(),
            heard: &|step| {
                let step = match step {
                    Step::Fetching { done, size } => AgentStep::Downloading { done, total: size },
                    Step::Unpacking => AgentStep::Unpacking,
                    Step::Starting => AgentStep::Starting,
                };
                self.setups.say(agent, stop, step);
            },
            start: &|program| runtime.block_on(says_its_version(program, &env, stop)),
        })
    }

    fn agent_fetched(
        &self,
        agent: &HarnessId,
        stop: &Arc<Stop>,
        done: Result<aere_programs::Copy, Error>,
    ) {
        let failed = match done {
            Ok(copy) => {
                tracing::info!(agent = agent.as_str(), version = %copy.version, "an agent was set up");
                // What npm said hours ago may be older than what it gave now.
                self.latest_releases.forget();
                self.cli_probes.forget_releases();
                None
            }
            Err(Error::Stopped) => None,
            Err(err) => {
                tracing::warn!(agent = agent.as_str(), %err, "an agent wasn't set up");
                Some(AgentStep::Failed {
                    reason: err.to_string(),
                    signing_in: false,
                })
            }
        };
        // Before anyone hears that it is over, and looks.
        self.programs_changed(agent);
        self.setups.ended(agent, stop, failed);
        self.look_for_versions(agent);
    }

    async fn sign_in_agent(
        self: &Arc<Self>,
        agent: &HarnessId,
        from_elsewhere: bool,
    ) -> CoreResult<()> {
        let is_opencode = agent.as_str() == HarnessId::OPENCODE;
        let way = Way::of(agent, from_elsewhere);
        if way.is_none() && !is_opencode {
            let why = "It is signed in to in a terminal.";
            return Err(ErrorBody::new(ErrorCode::Unsupported, why));
        }
        let to_pick = Way::to_pick(agent);
        let takes_code = way.is_some_and(|way| way.takes_code);
        let (program, env) = self.program_and_env(agent).await?;
        let (to, codes) = mpsc::channel(1);
        let (picked, mut picks) = mpsc::channel(1);
        let takes = Takes {
            code: (takes_code || is_opencode).then_some(to),
            pick: (is_opencode || !to_pick.is_empty()).then_some(picked),
        };
        let step = move |page, code| AgentStep::SigningIn {
            page,
            code,
            takes_code,
        };
        let first = match to_pick.is_empty() {
            true => step(None, None),
            false => AgentStep::Choosing {
                ways: to_pick.iter().map(|(way, _)| way.clone()).collect(),
            },
        };
        let stop = self.setups.begin(agent, first, takes);
        let within = self.opts.agents.sign_in_within;
        let (core, of) = (self.clone(), agent.clone());
        self.while_the_engine_runs(async move {
            let over = async {
                let told = tokio::time::timeout(within, stop.told()).await;
                // (What a stopped one says nobody hears.)
                Err(told.map_or_else(|_| "It took too long.".to_owned(), |()| String::new()))
            };
            let done = match way {
                Some(way) => {
                    let mut over = std::pin::pin!(over);
                    let picked = async {
                        if to_pick.is_empty() {
                            return Some(way);
                        }
                        loop {
                            let id = picks.recv().await?;
                            if let Some((_, way)) = to_pick.iter().find(|(way, _)| way.id == id) {
                                break Some(*way);
                            }
                        }
                    };
                    let picked = tokio::select! {
                        picked = picked => picked.ok_or_else(String::new),
                        why = &mut over => why.and(Err(String::new())),
                    };
                    match picked {
                        Ok(way) => {
                            let said = |page, code| core.setups.say(&of, &stop, step(page, code));
                            said(None, None);
                            sign_in::run(&program, &way, &env, codes, said, |_| {}, over).await
                        }
                        Err(why) => Err(why),
                    }
                }
                None => {
                    let signs_in = async {
                        let web = core.opts.web.clone();
                        let service = Service::start(&program, &env, web).await?;
                        let say = |step| core.setups.say(&of, &stop, step);
                        let failed = &core.setups.failed_ways;
                        service.sign_in(false, picks, codes, failed, say).await
                    };
                    // Its service ends with it, and so what it began.
                    tokio::select! {
                        done = signs_in => done,
                        over = over => over,
                    }
                }
            };
            // The person said who is to pay: not a key they gave it before.
            let is_in = done.is_ok();
            let done = done.and_then(|()| {
                core.keys.forget_own(&of).map_err(|err| {
                    format!(
                        "It is signed in, but still uses its API key, which couldn't be removed: {err}."
                    )
                })
            });
            let failed = done.err().map(|reason| AgentStep::Failed {
                reason,
                signing_in: true,
            });
            // Who is signed in, and what that account may use.
            match is_in {
                true => core.account_changed(&of),
                false => core.forget_agent(&of),
            }
            core.was_signed_in_here(&of, is_in, &stop).await;
            if is_in {
                // What has nothing to do still has the key, or the account before.
                core.rest_all(&of).await;
            }
            core.setups.ended(&of, &stop, failed);
            // (They gave it up themselves.)
            if stop.flag().load(std::sync::atomic::Ordering::Relaxed) {
                core.check_what_was_left(&of).await;
            }
        });
        Ok(())
    }

    pub(crate) async fn program_and_env(
        &self,
        agent: &HarnessId,
    ) -> CoreResult<(PathBuf, HashMap<String, String>)> {
        let env = self.env_async().await;
        let program = self.harness_bin(agent).map_err(|name| {
            ErrorBody::new(ErrorCode::Harness, format!("`{name}` isn't installed"))
        })?;
        let env = agent_env(&env, &harness_config(&self.config(), agent));
        Ok((program, env))
    }

    pub(crate) fn while_the_engine_runs(&self, work: impl Future<Output = ()> + Send + 'static) {
        let mut on = lock(&self.setups.signing_in);
        while on.try_join_next().is_some() {}
        on.spawn(work);
    }

    /// Have `agent` forget the account it is signed in to, or the one of
    /// them that `account` names.
    async fn sign_out_agent(
        self: &Arc<Self>,
        agent: &HarnessId,
        account: Option<String>,
    ) -> CoreResult<()> {
        let unsupported = |why: &str| ErrorBody::new(ErrorCode::Unsupported, why);
        let way = Way::out(agent);
        match (agent.as_str(), &account) {
            (HarnessId::OPENCODE, None) => return Err(unsupported("Say which account.")),
            (HarnessId::OPENCODE | HarnessId::COPILOT, _) => {}
            _ if way.is_some() => {}
            _ => return Err(unsupported("It is signed out of in a terminal.")),
        }
        let (program, env) = self.program_and_env(agent).await?;
        let stop = self
            .setups
            .begin(agent, AgentStep::SigningOut, Takes::default());
        let (core, of) = (self.clone(), agent.clone());
        self.while_the_engine_runs(async move {
            let over = async {
                let told = tokio::time::timeout(SIGN_OUT_WITHIN, stop.told()).await;
                told.map_err(|_| "It took too long.".to_owned())
            };
            // Else others are still signed in to it.
            let mut is_out = true;
            let done = match (way, account) {
                (Some(way), _) => {
                    let (_, codes) = mpsc::channel(1);
                    sign_in::run(&program, &way, &env, codes, |_, _| {}, |_| {}, over).await
                }
                (None, account) => {
                    let signs_out = async {
                        let Some(account) = account else {
                            let args = ["--acp", "--stdio"];
                            return sign_in::out_while_talking(&program, &args, &env).await;
                        };
                        let web = core.opts.web.clone();
                        let service = Service::start(&program, &env, web).await?;
                        service.sign_out(&account).await?;
                        let left = service.accounts().await.unwrap_or_default();
                        is_out = !left.iter().any(|one| one.state == AccountState::SignedIn);
                        Ok(())
                    };
                    tokio::select! {
                        done = signs_out => done,
                        over = over => over,
                    }
                }
            };
            if done.is_ok() && is_out {
                core.sign_ins_afar.signed_out_here(&of);
            }
            match done.is_ok() {
                true => core.account_changed(&of),
                false => core.forget_agent(&of),
            }
            // What has nothing to do still knows the account.
            core.rest_all(&of).await;
            let failed = done.err().map(|reason| AgentStep::Failed {
                reason,
                signing_in: false,
            });
            core.setups.ended(&of, &stop, failed);
        });
        Ok(())
    }

    /// `Request::AgentAccounts`: of those that say it.
    pub(crate) async fn agent_accounts(&self, agent: &HarnessId) -> CoreResult<Response> {
        let failed = |why: String| ErrorBody::new(ErrorCode::Harness, why);
        let (program, env) = self.program_and_env(agent).await?;
        let accounts = if agent.as_str() == HarnessId::OPENCODE {
            let service = Service::start(&program, &env, self.opts.web.clone()).await;
            service.map_err(failed)?.accounts().await.map_err(failed)?
        } else {
            let harness = self.harness(agent);
            let harness = harness.ok_or_else(|| failed("There is no such agent.".into()))?;
            let asks = move || harness.accounts(&env, Some(program));
            let asked = tokio::task::spawn_blocking(asks).await;
            let accounts = asked.map_err(crate::internal)?;
            accounts
                .map_err(|err| failed(format!("{err:#}")))?
                .unwrap_or_default()
        };
        Ok(Response::AgentAccounts { accounts })
    }

    /// Once `agent` is no longer being set up: why that failed, or whether
    /// it is there and nobody pressed `stop`.
    pub(crate) async fn agent_stood(&self, agent: &HarnessId, stop: &Stop) -> CoreResult<bool> {
        let mut stands = self.agent_setups();
        let is_over = |all: &Vec<AgentSetup>| {
            !all.iter()
                .any(|one| one.harness == *agent && one.step.is_busy())
        };
        let all = stands.wait_for(is_over).await.map_err(crate::internal)?;
        match all.iter().find(|one| one.harness == *agent) {
            Some(AgentSetup {
                step: AgentStep::Failed { reason, .. },
                ..
            }) => Err(ErrorBody::new(ErrorCode::Internal, reason.clone())),
            _ => Ok(!stop.flag().load(Ordering::Relaxed)),
        }
    }
}

/// Start `program` once. What it says when it doesn't run is for the person.
async fn says_its_version(
    program: &Path,
    env: &HashMap<String, String>,
    stop: &Stop,
) -> Result<(), String> {
    let ask = async || {
        let mut command = tokio::process::Command::new(program);
        command.arg("--version").env_clear().envs(env);
        crate::in_no_project(command.as_std_mut(), env);
        command.stdin(std::process::Stdio::null());
        loft_harness::process::output_within(&mut command, FIRST_START).await
    };
    let said = async {
        // While it was written, another thread may have started a program,
        // which holds the file open for a moment.
        for _ in 0..40 {
            match ask().await {
                Err(err) if err.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                said => return said,
            }
        }
        ask().await
    };
    let said = tokio::select! {
        said = said => said,
        // What is said then doesn't matter.
        () = stop.told() => return Err(String::new()),
    };
    match said {
        Err(err) => Err(format!("{err}.")),
        Ok(None) => Err("It didn't answer.".into()),
        Ok(Some(said)) if said.status.success() => Ok(()),
        Ok(Some(said)) => Err(sign_in::last_line(&String::from_utf8_lossy(&said.stderr))),
    }
}
