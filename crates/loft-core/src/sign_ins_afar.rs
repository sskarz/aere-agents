// Changed for Aere Agents: new here.
//! Signing an agent in again from the person's iPhone: its sign-in here ended,
//! and nobody is at this computer. The agent signs in itself, as in
//! `sign_in.rs` and `opencode_accounts.rs`, in one of the ways that end on
//! another device.
//!
//! A phone may start that, not choose it:
//! - only for an agent that was signed in here before, and that the person
//!   didn't sign out here;
//! - only on the pages in [`pages`];
//! - where the agent says whose account it is (Claude Code, Codex), another
//!   one than before is signed out again. Of the one before only a salted hash
//!   and a shortened form are kept.
//!
//! Neither the page's address nor a code is logged or kept.

use crate::agent_setup::SIGN_OUT_WITHIN;
use crate::browser_app::Stop;
use crate::forks::harness_display;
use crate::opencode_accounts::Service;
use crate::sign_in::{self, Way};
use crate::{Core, lock};
use aere_wire::{Id, SignIn, SignInAsk, SignInChoice, SignInOffer, SignInPage, SignInStep};
use loft_protocol::{AccountState, AgentStep, HarnessId, HarnessStatus, SecretString, ThreadId};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::{mpsc, watch};

/// Those that can be signed in again from a phone.
const KNOWN: [&str; 4] = [
    HarnessId::CLAUDE,
    HarnessId::CODEX,
    HarnessId::ANTIGRAVITY,
    HarnessId::OPENCODE,
];
/// It is offered this long before a sign-in ends.
const SOON: f64 = 3.0 * 86_400.0;
/// How often the agents are asked whose account it is, at most.
const LOOK_EVERY: Duration = Duration::from_secs(3600);
/// The same, after a sign-in whose end nobody saw.
const LEFT_EVERY: Duration = Duration::from_secs(60);
/// Begun by one phone in [`TRIES_WITHIN`].
const MOST_TRIES: usize = 8;
const TRIES_WITHIN: Duration = Duration::from_secs(600);
/// How long an agent gets to say whose account it is.
const SAYS_WITHIN: Duration = Duration::from_secs(20);
/// Of whose account it is.
const LONGEST_ACCOUNT: usize = 120;

/// What Claude Code takes before its own sign-in.
const CLAUDES: [&str; 3] = [
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "CLAUDE_CODE_OAUTH_TOKEN",
];

const IS_OVER: &str = "That sign-in is over. Start it again.";
const ONLY_HERE: &str = "That agent can only be signed in on that computer itself.";
const TOO_OFTEN: &str = "That was tried many times just now. Wait a few minutes.";
const DIDNT_FINISH: &str = "The sign-in didn\u{2019}t finish.";
const TOO_LONG: &str = "The sign-in took too long.";
const STOPPED: &str = "The sign-in was stopped.";

/// The only hosts whose pages a sign-in opens: what an agent printed isn't
/// believed by itself. The phone has the same list.
fn pages(agent: &str) -> &'static [&'static str] {
    match agent {
        HarnessId::CLAUDE => &["claude.ai", "claude.com"],
        HarnessId::CODEX => &["auth.openai.com"],
        HarnessId::ANTIGRAVITY => &["accounts.google.com", "antigravity.google"],
        HarnessId::OPENCODE => &["auth.openai.com", "github.com"],
        _ => &[],
    }
}

/// Whether the agent says whose account it is.
fn says_whose(agent: &str) -> bool {
    matches!(agent, HarnessId::CLAUDE | HarnessId::CODEX)
}

fn may_open(agent: &HarnessId, page: &str) -> bool {
    let Ok(page) = url::Url::parse(page) else {
        return false;
    };
    page.scheme() == "https"
        && page.username().is_empty()
        && page.password().is_none()
        && page.port().is_none()
        && (page.host_str()).is_some_and(|host| pages(agent.as_str()).contains(&host))
}

/// What a chat says whose agent nobody is signed in to. (The iPhone app knows
/// it by its words: the message waits there then.)
pub(crate) fn signed_out(agent: &HarnessId) -> String {
    let name = harness_display(agent);
    format!("{name} isn't signed in. Sign in from Settings ▸ AI Agents, then go on here.")
}

/// "sam@example.com" as "sa…@example.com": enough for its owner to know which
/// one it was.
fn shortened(account: &str) -> String {
    let (name, host) = match account.rfind('@') {
        Some(at) => account.split_at(at),
        None => (account, ""),
    };
    let name: String = name.chars().take(2).collect();
    format!("{name}\u{2026}{host}")
}

/// What is known of an agent that was signed in here.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Known {
    /// The person signed it out here, or it never had an account but a key.
    is_signed_out_here: bool,
    salt: String,
    /// Whose it is, hashed.
    account: Option<String>,
    shortened: Option<String>,
    /// In seconds since 1970.
    ends_at: Option<f64>,
    /// A phone's person was on the sign-in page, and whose account it is now
    /// wasn't looked at since.
    is_unchecked: bool,
    out: Option<Out>,
}

/// It is signed out.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Out {
    /// As it says itself.
    Says,
    /// It refused a message for it. That it says it is signed in means nothing
    /// then.
    Refused,
}

impl Known {
    fn hash(&self, account: &str) -> String {
        let text = self.salt.clone() + &account.trim().to_lowercase();
        let hash = Sha256::digest(text.as_bytes());
        hash.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    fn set(&mut self, account: &str) {
        if self.salt.is_empty() {
            self.salt = uuid::Uuid::new_v4().to_string();
        }
        self.account = Some(self.hash(account));
        self.shortened = Some(shortened(account));
    }

    /// It says that somebody is signed in, or that nobody has to be. That
    /// means nothing for one that refused a message.
    fn isnt_out_as_it_says(&mut self) {
        self.out = self.out.filter(|out| *out == Out::Refused);
    }

    fn is_another(&self, account: &str) -> bool {
        (self.account.as_ref()).is_some_and(|before| *before != self.hash(account))
    }
}

/// One sign-in from a phone. One that is over stays until the phone begins
/// another: it may not have heard of it yet.
struct Run {
    phone: String,
    agent: HarnessId,
    id: Id,
    step: SignInStep,
    /// As shown before the person sent a code.
    page: Option<SignInPage>,
    ways: Vec<String>,
    /// The person sent a code from the page.
    has_code: bool,
    /// The agent says it is signed in. From here on it goes to its end,
    /// whatever the phone does: a wrong account mustn't stay.
    is_in: bool,
    stop: Arc<Stop>,
    codes: mpsc::Sender<SecretString>,
    picks: mpsc::Sender<String>,
}

#[derive(Default)]
struct State {
    /// Read when somebody first wants it.
    known: Option<BTreeMap<String, Known>>,
    runs: Vec<Run>,
    tries: HashMap<String, Vec<Instant>>,
    /// When an agent was last asked whose account it is.
    looked: HashMap<HarnessId, Instant>,
    is_looking: bool,
}

pub(crate) struct SignInsAfar {
    file: Option<PathBuf>,
    state: Mutex<State>,
    changed: watch::Sender<()>,
}

/// Whose account an agent is signed in to.
enum Whose {
    Nobodys,
    /// `account`: it may not say.
    Theirs {
        account: Option<String>,
        ends_at: Option<f64>,
    },
    /// It answers by something else of the person's own, and says nothing of
    /// an account.
    Unused,
}

enum Checked {
    Fine {
        account: Option<String>,
        ends_at: Option<f64>,
    },
    SignedOut,
    /// It doesn't say whose it is now, and it was somebody's before.
    Unknown,
    Other {
        was: Option<String>,
        now: String,
        is_out: bool,
    },
    /// The person does something else with it here.
    Stopped,
}

impl SignInsAfar {
    pub fn new(file: Option<PathBuf>) -> Self {
        Self {
            file,
            state: Mutex::default(),
            changed: watch::channel(()).0,
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        let mut state = lock(&self.state);
        if state.known.is_none() {
            let file = self.file.as_deref();
            let json = file.and_then(|file| std::fs::read(file).ok());
            let known = json.and_then(|json| serde_json::from_slice(&json).ok());
            state.known = Some(known.unwrap_or_default());
        }
        state
    }

    fn known(&self, agent: &HarnessId) -> Option<Known> {
        let state = self.state();
        state.known.as_ref()?.get(agent.as_str()).cloned()
    }

    /// `None` stays, or becomes, unknown.
    fn change(&self, agent: &HarnessId, change: impl FnOnce(Option<Known>) -> Option<Known>) {
        if !KNOWN.contains(&agent.as_str()) {
            return;
        }
        let mut state = self.state();
        let all = state.known.get_or_insert_default();
        let before = all.get(agent.as_str()).cloned();
        let now = change(before.clone());
        if now == before {
            return;
        }
        match now {
            Some(now) => all.insert(agent.to_string(), now),
            None => all.remove(agent.as_str()),
        };
        if let Some(file) = &self.file {
            let json = serde_json::to_vec_pretty(all).map_err(std::io::Error::other);
            if let Err(err) = json.and_then(|json| loft_config::replace_private(file, &json)) {
                tracing::warn!(%err, "couldn't write down who is signed in");
            }
        }
        drop(state);
        self.changed.send_replace(());
    }

    /// The same, of one that is known.
    fn change_known(&self, agent: &HarnessId, change: impl FnOnce(&mut Known)) {
        self.change(agent, |known| {
            known.map(|mut known| {
                change(&mut known);
                known
            })
        });
    }

    /// The person signed it in here, maybe as somebody else.
    pub fn signed_in_here(&self, agent: &HarnessId) {
        self.change(agent, |_| Some(Known::default()));
        self.state().looked.remove(agent);
    }

    pub fn signed_out_here(&self, agent: &HarnessId) {
        let known = Known {
            is_signed_out_here: true,
            ..Known::default()
        };
        self.change(agent, |_| Some(known));
        // An answer from before is about the account that is gone.
        self.state().looked.remove(agent);
    }

    /// It is signed in to with a key now, or not any more. Whose account it was
    /// before stays known. A key is nobody's account: an agent that had none
    /// isn't signed in to from elsewhere once the key is gone.
    pub fn key_changed(&self, agent: &HarnessId) {
        // (Its keys stand beside its accounts.)
        if agent.as_str() == HarnessId::OPENCODE {
            return;
        }
        self.change(agent, |known| {
            Some(match known {
                Some(known) => Known {
                    ends_at: None,
                    out: None,
                    ..known
                },
                None => Known {
                    is_signed_out_here: true,
                    ..Known::default()
                },
            })
        });
        self.state().looked.remove(agent);
    }

    /// It answered a message, so somebody is signed in to it.
    pub fn worked(&self, agent: &HarnessId) {
        let is_opencode = agent.as_str() == HarnessId::OPENCODE;
        self.change(agent, |known| {
            // (OpenCode says it nowhere else.)
            let known = known.or_else(|| is_opencode.then(Known::default));
            known.map(|known| Known { out: None, ..known })
        });
    }

    /// It refused a message because nobody is signed in to it.
    fn refused(&self, agent: &HarnessId) {
        self.change_known(agent, |known| known.out = Some(Out::Refused));
    }

    fn is_unchecked(&self, agent: &HarnessId) -> bool {
        (self.known(agent)).is_some_and(|known| known.is_unchecked)
    }

    /// How `agent` stands without a key of the person's.
    pub fn heard(&self, agent: &HarnessId, status: &HarnessStatus) {
        let Some(auth) = &status.auth else { return };
        // (Claude Code's files are looked at for this, and they stay when its
        // sign-in ends.)
        if auth.signed_in && says_whose(agent.as_str()) {
            return self.is_maybe_in(agent);
        }
        let is_antigravity = agent.as_str() == HarnessId::ANTIGRAVITY;
        self.change(agent, |known| {
            if !auth.signed_in {
                return known.map(|known| Known {
                    out: known.out.or(Some(Out::Says)),
                    ..known
                });
            }
            match known {
                None => is_antigravity.then(Known::default),
                Some(known) if known.is_signed_out_here && is_antigravity => Some(Known::default()),
                Some(known) => Some(Known {
                    out: known.out.filter(|out| *out == Out::Refused),
                    ..known
                }),
            }
        });
    }

    /// One that said it is out is asked again when a phone is there.
    fn is_maybe_in(&self, agent: &HarnessId) {
        if (self.known(agent)).is_some_and(|known| known.out == Some(Out::Says)) {
            self.state().looked.remove(agent);
            self.changed.send_replace(());
        }
    }

    // The runs

    fn run<T>(&self, id: Id, of: impl FnOnce(&mut Run) -> T) -> Option<T> {
        let mut state = self.state();
        state.runs.iter_mut().find(|run| run.id == id).map(of)
    }

    /// Unless it is over already.
    fn say(&self, id: Id, step: SignInStep) {
        let is_new = self.run(id, |run| {
            let is_new = !run.step.is_over() && run.step != step;
            if is_new {
                run.step = step;
            }
            is_new
        });
        if is_new == Some(true) {
            self.changed.send_replace(());
        }
    }

    /// Nobody waits for the end of `agent`'s sign-ins from phones any more.
    fn give_up(&self, core: &Core, agent: &HarnessId, by: &str, why: &str) {
        let mut state = self.state();
        for run in state.runs.iter_mut().filter(|run| run.agent == *agent) {
            if run.step.is_over() || run.is_in {
                continue;
            }
            run.stop.stop();
            core.setups.ended(agent, &run.stop, None);
            run.step = SignInStep::Failed { why: why.into() };
        }
        // Its own is replaced by what it does next.
        let goes_on = |run: &Run| run.is_in && !run.step.is_over();
        (state.runs).retain(|run| run.phone != by || run.agent != *agent || goes_on(run));
        drop(state);
        self.changed.send_replace(());
    }
}

impl Core {
    /// Changes whenever what the two below say does.
    pub fn sign_in_changes(&self) -> watch::Receiver<()> {
        self.sign_ins_afar.changed.subscribe()
    }

    /// The agents that a phone may sign in again.
    pub fn sign_in_offers(&self) -> Vec<SignInOffer> {
        let state = self.sign_ins_afar.state();
        let known = state.known.iter().flatten();
        let known: HashMap<_, _> = known.map(|(agent, known)| (&**agent, known)).collect();
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let now = now.map_or(0.0, |now| now.as_secs_f64());
        let offers = KNOWN.into_iter().filter_map(|agent| {
            let known = known.get(agent).filter(|known| !known.is_signed_out_here)?;
            // Another account couldn't be told from it.
            if known.account.is_none() && says_whose(agent) {
                return None;
            }
            let ends_at = known.ends_at.filter(|at| at - now < SOON);
            let is_due = known.out.is_some() || ends_at.is_some();
            let id = HarnessId(agent.into());
            (is_due && self.check_turned_on(&id).is_ok()).then(|| SignInOffer {
                agent: agent.into(),
                name: harness_display(&id),
                ends_at: ends_at.filter(|_| known.out.is_none()),
            })
        });
        offers.collect()
    }

    /// How far those are that `phone` began.
    pub fn sign_ins_of(&self, phone: &str) -> Vec<SignIn> {
        let state = self.sign_ins_afar.state();
        let its = state.runs.iter().filter(|run| run.phone == phone);
        its.map(|run| SignIn {
            run: run.id,
            agent: run.agent.to_string(),
            step: run.step.clone(),
        })
        .collect()
    }

    /// `phone` may not come in any more.
    pub fn forget_phone(&self, phone: &str) {
        let mut state = self.sign_ins_afar.state();
        for run in state.runs.iter().filter(|run| run.phone == phone) {
            if !run.step.is_over() && !run.is_in {
                run.stop.stop();
                self.setups.ended(&run.agent, &run.stop, None);
            }
        }
        state.runs.retain(|run| run.phone != phone);
        state.tries.remove(phone);
    }

    /// Whether nobody is signed in to `agent`, which just refused a message
    /// for that. One with a key isn't signed out: its key wasn't taken.
    pub(crate) fn is_signed_out(&self, chat: &ThreadId, agent: &HarnessId) -> bool {
        let signs_in_here =
            Way::of(agent, false).is_some() || agent.as_str() == HarnessId::OPENCODE;
        if !signs_in_here || self.has_key(agent) || self.who_pays.is_by_key(chat) {
            return false;
        }
        self.sign_ins_afar.refused(agent);
        true
    }

    fn has_key(&self, agent: &HarnessId) -> bool {
        let env = crate::agent_env(&self.env(), &crate::harness_config(&self.config(), agent));
        let is_set = |name: &&str| env.get(*name).is_some_and(|value| !value.is_empty());
        // (Whoever signs Claude Code in doesn't change those.)
        let is_claudes = agent.as_str() == HarnessId::CLAUDE && CLAUDES.iter().any(is_set);
        is_claudes || self.keys.signs_in(agent, &env)
    }

    /// The person did something on `phone`. How far it is by then is said in
    /// [`Self::sign_ins_of`].
    pub fn sign_in_from_afar(
        self: &Arc<Self>,
        phone: &str,
        id: Id,
        ask: SignInAsk,
    ) -> Result<(), String> {
        let afar = &self.sign_ins_afar;
        let is_its = |run: &&mut Run| run.id == id && run.phone == phone;
        let mut state = afar.state();
        // (Each makes its own.)
        if state
            .runs
            .iter()
            .any(|run| run.id == id && run.phone != phone)
        {
            return Err(IS_OVER.into());
        }
        let run = state.runs.iter_mut().find(is_its);
        let (run, ask) = match (run, ask) {
            // (Asked twice.)
            (Some(run), SignInAsk::Start { agent }) if run.agent.as_str() == agent => {
                return Ok(());
            }
            (None, SignInAsk::Start { agent }) => {
                drop(state);
                return self.start_from_afar(phone, id, HarnessId(agent));
            }
            (None, SignInAsk::Stop {}) => return Ok(()),
            // It ran out, or the engine was started again meanwhile.
            (None, _) | (Some(_), SignInAsk::Start { .. }) => return Err(IS_OVER.into()),
            (Some(run), ask) => (run, ask),
        };
        match (ask, &run.step) {
            (SignInAsk::Stop {}, _) => {
                if !run.is_in {
                    run.stop.stop();
                    self.setups.ended(&run.agent, &run.stop, None);
                }
                state.runs.retain(|run| run.id != id);
            }
            (SignInAsk::Pick { way }, SignInStep::Choose { .. }) if run.ways.contains(&way) => {
                run.picks.try_send(way).map_err(|_| IS_OVER)?;
                run.step = SignInStep::Starting {};
            }
            (SignInAsk::Code { code }, SignInStep::Page { page }) if page.takes_code => {
                let code = code.trim();
                if code.is_empty()
                    || code.chars().count() > SignInAsk::MAX_CODE_CHARACTERS
                    || code.contains(char::is_control)
                {
                    return Err("That isn\u{2019}t a code.".into());
                }
                let code = SecretString::new(code);
                run.codes.try_send(code).map_err(|_| IS_OVER)?;
                run.has_code = true;
                run.step = SignInStep::Checking {};
            }
            _ => return Err(IS_OVER.into()),
        }
        drop(state);
        afar.changed.send_replace(());
        Ok(())
    }

    fn start_from_afar(
        self: &Arc<Self>,
        phone: &str,
        id: Id,
        agent: HarnessId,
    ) -> Result<(), String> {
        let afar = &self.sign_ins_afar;
        let offers = self.sign_in_offers();
        let offer = offers.into_iter().find(|one| one.agent == agent.as_str());
        let name = offer.ok_or(ONLY_HERE)?.name;
        {
            let mut state = afar.state();
            let tries = state.tries.entry(phone.to_owned()).or_default();
            tries.retain(|at| at.elapsed() < TRIES_WITHIN);
            if tries.len() >= MOST_TRIES {
                return Err(TOO_OFTEN.into());
            }
            tries.push(Instant::now());
        }
        let why = format!("{name} is being signed in from another phone.");
        afar.give_up(self, &agent, phone, &why);
        let step = AgentStep::SigningIn {
            page: None,
            code: None,
            takes_code: false,
        };
        let Some(stop) = self.setups.begin_if_free(&agent, step) else {
            let busy = || format!("{name} is busy right now. Try again in a minute.");
            return Err(self.setups.why_no_key(&agent, &name).unwrap_or_else(busy));
        };
        let (codes, takes_codes) = mpsc::channel(1);
        let (picks, takes_picks) = mpsc::channel(1);
        afar.state().runs.push(Run {
            phone: phone.to_owned(),
            agent: agent.clone(),
            id,
            step: SignInStep::Starting {},
            page: None,
            ways: Vec::new(),
            has_code: false,
            is_in: false,
            stop: stop.clone(),
            codes,
            picks,
        });
        afar.changed.send_replace(());
        let core = self.clone();
        self.while_the_engine_runs(async move {
            let one = One {
                core: &core,
                id,
                agent,
                name,
                stop,
            };
            one.goes_on(takes_codes, takes_picks).await;
        });
        Ok(())
    }

    /// A phone is there: whose the agents' accounts are, and how long they are
    /// signed in. No model is asked anything.
    pub fn look_at_sign_ins(self: &Arc<Self>) {
        let agents = [HarnessId::CLAUDE, HarnessId::CODEX].map(|id| HarnessId(id.into()));
        let is_free = |agent: &HarnessId| {
            self.check_turned_on(agent).is_ok()
                && !self.setups.is_at(agent)
                && self.harness_bin(agent).is_ok()
        };
        // (Nobody is asked to sign in to one with a key.)
        let keyed = agents.clone().map(|agent| self.has_key(&agent));
        let mut state = self.sign_ins_afar.state();
        if state.is_looking {
            return;
        }
        let is_due = |agent: &HarnessId, has_key: bool| {
            let known = state.known.as_ref().and_then(|all| all.get(agent.as_str()));
            let looked = state.looked.get(agent);
            let is_old = |every| looked.is_none_or(|at| at.elapsed() >= every);
            let is_refused = known.is_some_and(|known| known.out == Some(Out::Refused));
            match known.is_some_and(|known| known.is_unchecked) {
                true => is_old(LEFT_EVERY),
                false => is_old(LOOK_EVERY) && !has_key && !is_refused,
            }
        };
        let due: Vec<_> = agents
            .into_iter()
            .zip(keyed)
            .filter(|(agent, has_key)| is_due(agent, *has_key) && is_free(agent))
            .map(|(agent, _)| agent)
            .collect();
        if due.is_empty() {
            return;
        }
        state.is_looking = true;
        for agent in &due {
            state.looked.insert(agent.clone(), Instant::now());
        }
        drop(state);
        let core = self.clone();
        self.while_the_engine_runs(async move {
            for agent in due {
                core.look_at_sign_in(&agent).await;
            }
            core.sign_ins_afar.state().is_looking = false;
        });
    }

    /// The engine started: one that a phone's person was at when it stopped.
    pub fn look_at_left_sign_ins(self: &Arc<Self>) {
        for agent in KNOWN.map(|id| HarnessId(id.into())) {
            if self.sign_ins_afar.is_unchecked(&agent) {
                let core = self.clone();
                self.while_the_engine_runs(async move { core.check_what_was_left(&agent).await });
            }
        }
    }

    /// The person signed it in here, or didn't in the end (`is_in`): `stop` is
    /// theirs. Whose it is has to be known before it ends, and what a phone
    /// had left when they took over is looked at.
    pub(crate) async fn was_signed_in_here(
        self: &Arc<Self>,
        agent: &HarnessId,
        is_in: bool,
        stop: &Stop,
    ) {
        let afar = &self.sign_ins_afar;
        if is_in {
            afar.signed_in_here(agent);
            if says_whose(agent.as_str())
                && let Some(Whose::Theirs { account, ends_at }) = self.whose_account(agent).await
            {
                afar.state().looked.insert(agent.clone(), Instant::now());
                afar.change_known(agent, |known| {
                    if let Some(account) = &account {
                        known.set(account);
                    }
                    known.ends_at = ends_at;
                });
            }
        } else if afar.is_unchecked(agent) {
            self.settles(agent, stop).await;
        }
    }

    async fn look_at_sign_in(self: &Arc<Self>, agent: &HarnessId) {
        let afar = &self.sign_ins_afar;
        if afar.is_unchecked(agent) {
            self.check_what_was_left(agent).await;
            return;
        }
        let whose = self.whose_account(agent).await;
        // Somebody signs it in right now, or did, or out.
        if self.setups.is_at(agent) || !afar.state().looked.contains_key(agent) {
            return;
        }
        let (account, ends_at) = match whose {
            Some(Whose::Theirs { account, ends_at }) => (account, ends_at),
            Some(Whose::Nobodys) => {
                return afar.change_known(agent, |known| known.out = known.out.or(Some(Out::Says)));
            }
            Some(Whose::Unused) => {
                return afar.change_known(agent, Known::isnt_out_as_it_says);
            }
            None => return,
        };
        afar.change(agent, |known| {
            let mut known = known.unwrap_or_default();
            if known.is_unchecked || known.is_signed_out_here && account.is_none() {
                return Some(known);
            }
            // (Signed in again in a terminal, say.)
            known.is_signed_out_here = false;
            known.isnt_out_as_it_says();
            if let Some(account) = &account {
                known.set(account);
            }
            known.ends_at = ends_at;
            Some(known)
        });
    }

    /// A phone's person was on the page, and nobody knows what came of it.
    pub(crate) async fn check_what_was_left(self: &Arc<Self>, agent: &HarnessId) {
        if !self.sign_ins_afar.is_unchecked(agent) {
            return;
        }
        // (Not `SigningIn`: nobody can do anything about it.)
        let Some(stop) = self.setups.begin_if_free(agent, AgentStep::SigningOut) else {
            return;
        };
        self.settles(agent, &stop).await;
        self.setups.ended(agent, &stop, None);
    }

    async fn settles(self: &Arc<Self>, agent: &HarnessId, stop: &Stop) {
        if let Checked::Fine { account, ends_at } = self.check_account(agent, stop).await {
            self.sign_ins_afar.change_known(agent, |known| {
                if let Some(account) = &account {
                    known.set(account);
                    // (Whoever gave it up is as much signed out as before.)
                    known.isnt_out_as_it_says();
                }
                known.ends_at = ends_at;
            });
            self.forget_agent(agent);
        }
    }

    /// `None`: it doesn't say, or can't be asked.
    async fn whose_account(&self, agent: &HarnessId) -> Option<Whose> {
        let (program, env) = self.program_and_env(agent).await.ok()?;
        if agent.as_str() == HarnessId::CLAUDE {
            return claudes(&program, &env).await;
        }
        let harness = self.harness(agent)?;
        let asks = move || harness.accounts(&env, Some(program));
        let accounts = tokio::task::spawn_blocking(asks).await.ok()?.ok()??;
        let account = accounts.into_iter().next()?;
        match account.state {
            AccountState::SignedIn | AccountState::Ended => Some(Whose::Theirs {
                account: account.label,
                ends_at: None,
            }),
            AccountState::SignedOut => Some(Whose::Nobodys),
            AccountState::Other => Some(Whose::Unused),
            AccountState::Key => None,
        }
    }

    /// Whose account it is after somebody signed in from a phone, or began to.
    /// Another one than before is signed out again.
    async fn check_account(self: &Arc<Self>, agent: &HarnessId, stop: &Stop) -> Checked {
        let afar = &self.sign_ins_afar;
        let looks = async {
            let mut found = self.whose_account(agent).await;
            if found.is_none() {
                tokio::time::sleep(Duration::from_secs(1)).await;
                found = self.whose_account(agent).await;
            }
            found
        };
        let found = tokio::select! {
            found = looks => found,
            () = stop.told() => return Checked::Stopped,
        };
        let known = afar.known(agent).unwrap_or_default();
        let settled = || afar.change_known(agent, |known| known.is_unchecked = false);
        let (account, ends_at) = match found {
            Some(Whose::Nobodys) => {
                settled();
                return Checked::SignedOut;
            }
            Some(Whose::Theirs { account, ends_at }) => (account, ends_at),
            Some(Whose::Unused) | None => (None, None),
        };
        // Looked at again the next time a phone comes.
        if account.is_none() && known.account.is_some() {
            return Checked::Unknown;
        }
        let Some(now) = account.clone().filter(|now| known.is_another(now)) else {
            settled();
            return Checked::Fine { account, ends_at };
        };
        let is_out = self.signs_out(agent, stop).await;
        afar.change_known(agent, |known| {
            known.out = Some(Out::Refused);
            known.is_unchecked = !is_out;
        });
        // What has nothing to do may have begun with it.
        self.account_changed(agent);
        self.rest_all(agent).await;
        Checked::Other {
            was: known.shortened,
            now,
            is_out,
        }
    }

    async fn signs_out(&self, agent: &HarnessId, stop: &Stop) -> bool {
        let Some(way) = Way::out(agent) else {
            return false;
        };
        let Ok((program, env)) = self.program_and_env(agent).await else {
            return false;
        };
        let over = async {
            let told = tokio::time::timeout(SIGN_OUT_WITHIN, stop.told()).await;
            told.map_err(|_| TOO_LONG.to_owned())?;
            Err(STOPPED.to_owned())
        };
        let (_, codes) = mpsc::channel(1);
        let nobody = |_, _| {};
        let out = sign_in::run(&program, &way, &env, codes, nobody, |_| {}, over);
        out.await.is_ok()
    }
}

/// One sign-in, as it goes on.
struct One<'a> {
    core: &'a Arc<Core>,
    id: Id,
    agent: HarnessId,
    name: String,
    stop: Arc<Stop>,
}

impl One<'_> {
    fn afar(&self) -> &SignInsAfar {
        &self.core.sign_ins_afar
    }

    fn is_stopped(&self) -> bool {
        self.stop.flag().load(std::sync::atomic::Ordering::Relaxed)
    }

    async fn goes_on(&self, codes: mpsc::Receiver<SecretString>, picks: mpsc::Receiver<String>) {
        let (setups, afar) = (&self.core.setups, self.afar());
        let step = match self.agent_signs_in(codes, picks).await {
            Ok(()) => {
                let step = self.is_in().await;
                if self.is_stopped() {
                    setups.ended(&self.agent, &self.stop, None);
                    self.core.check_what_was_left(&self.agent).await;
                }
                step
            }
            Err(why) => {
                let is_here = self.is_stopped() && setups.is_at(&self.agent);
                let why = match is_here {
                    true => format!("{} is being signed in on that computer.", self.name),
                    false => why,
                };
                // Before its account is looked at: that may take a while.
                afar.say(self.id, SignInStep::Failed { why: why.clone() });
                setups.ended(&self.agent, &self.stop, None);
                self.core.check_what_was_left(&self.agent).await;
                SignInStep::Failed { why }
            }
        };
        // What was known of it is no longer true, for whoever asks now that
        // it is done.
        self.core.forget_agent(&self.agent);
        setups.ended(&self.agent, &self.stop, None);
        afar.say(self.id, step);
        afar.changed.send_replace(());
    }

    async fn agent_signs_in(
        &self,
        codes: mpsc::Receiver<SecretString>,
        picks: mpsc::Receiver<String>,
    ) -> Result<(), String> {
        let (core, name) = (self.core, &self.name);
        let (program, mut env) = (core.program_and_env(&self.agent).await)
            .map_err(|_| format!("{name} isn\u{2019}t set up on that computer any more."))?;
        // The page is for the phone. (Claude Code opens it with this program,
        // where one is named.)
        if cfg!(unix) {
            env.insert("BROWSER".into(), "/usr/bin/true".into());
        }
        let (refuses, mut refused) = mpsc::channel::<String>(1);
        let parts = &core.opts.agents;
        let no_page = async {
            tokio::time::sleep(parts.page_within).await;
            let is_there = |run: &mut Run| run.page.is_some() || !run.ways.is_empty();
            if self.afar().run(self.id, is_there) != Some(false) {
                std::future::pending::<()>().await;
            }
        };
        let over = async {
            Err(tokio::select! {
                () = self.stop.told() => STOPPED.to_owned(),
                Some(why) = refused.recv() => why,
                () = no_page => format!("{name} didn\u{2019}t name its sign-in page."),
                () = tokio::time::sleep(parts.sign_in_afar_within) => TOO_LONG.to_owned(),
            })
        };
        let show = |page: String, code: Option<String>, takes_code: bool| {
            if !self.shows(page, code, takes_code) {
                let why = format!(
                    "{name} named a page Aere doesn\u{2019}t know, so it wasn\u{2019}t opened."
                );
                let _ = refuses.try_send(why);
            }
        };
        let done = match Way::of(&self.agent, true) {
            Some(way) => {
                let said = |page: Option<String>, code: Option<String>| {
                    // One without a code to type there takes one from there.
                    if let Some(page) = page.filter(|_| way.takes_code || code.is_some()) {
                        show(page, code.filter(|_| !way.takes_code), way.takes_code);
                    }
                };
                let replied = |words| self.replied(words);
                let done = sign_in::run(&program, &way, &env, codes, said, replied, over).await;
                let has_code = || self.afar().run(self.id, |run| run.has_code) == Some(true);
                done.map_err(|why| match why {
                    why if why == STOPPED || why == TOO_LONG => why,
                    // (Antigravity ends at a wrong code.)
                    _ if has_code() => format!("{name} didn\u{2019}t take that code."),
                    why => why,
                })
            }
            None => {
                let signs_in = async {
                    let web = core.opts.web.clone();
                    let service = Service::start(&program, &env, web).await?;
                    let say = |step| match step {
                        AgentStep::Choosing { ways } => self.asks_which(ways),
                        AgentStep::SigningIn {
                            page: Some(page),
                            code,
                            takes_code,
                        } => show(page, code, takes_code),
                        _ => {}
                    };
                    let failed = &core.setups.failed_ways;
                    service.sign_in(true, picks, codes, failed, say).await
                };
                // Its service ends with it, and so what it began.
                tokio::select! {
                    done = signs_in => done,
                    over = over => over,
                }
            }
        };
        done.map_err(|why| match why.is_empty() {
            true => DIDNT_FINISH.to_owned(),
            false => why,
        })
    }

    /// Whether it may be. One page is all there is.
    fn shows(&self, address: String, code: Option<String>, takes_code: bool) -> bool {
        let is_shown = |run: &mut Run| run.page.is_some();
        if self.afar().run(self.id, is_shown) != Some(false) {
            return true;
        }
        if !may_open(&self.agent, &address) {
            return false;
        }
        // Before the person can have signed in there.
        if says_whose(self.agent.as_str()) {
            let left = |known: &mut Known| known.is_unchecked = true;
            self.afar().change_known(&self.agent, left);
        }
        let page = SignInPage {
            address,
            code,
            takes_code,
            said: None,
        };
        self.afar()
            .run(self.id, |run| run.page = Some(page.clone()));
        self.afar().say(self.id, SignInStep::Page { page });
        true
    }

    /// It didn't take the code, and waits for another.
    fn replied(&self, words: String) {
        let page = self.afar().run(self.id, |run| {
            (run.page.clone()).filter(|_| run.step == SignInStep::Checking {})
        });
        if let Some(mut page) = page.flatten() {
            page.said = Some(words);
            self.afar().say(self.id, SignInStep::Page { page });
        }
    }

    fn asks_which(&self, ways: Vec<loft_protocol::SignInWay>) {
        let ids = ways.iter().map(|way| way.id.clone()).collect();
        self.afar().run(self.id, |run| run.ways = ids);
        let choice = |way: loft_protocol::SignInWay| SignInChoice {
            id: way.id,
            name: way.label,
        };
        let ways = ways.into_iter().map(choice).collect();
        self.afar().say(self.id, SignInStep::Choose { ways });
    }

    /// The agent says it is signed in.
    async fn is_in(&self) -> SignInStep {
        let (core, afar, agent, name) = (self.core, self.afar(), &self.agent, &self.name);
        afar.run(self.id, |run| run.is_in = true);
        // What it refused was before this. From here on what it says counts.
        afar.change_known(agent, |known| {
            if known.out == Some(Out::Refused) {
                known.out = Some(Out::Says);
            }
        });
        afar.say(self.id, SignInStep::Checking {});
        let failed = |why: String| SignInStep::Failed { why };
        let checked = match says_whose(agent.as_str()) {
            true => core.check_account(agent, &self.stop).await,
            false => Checked::Fine {
                account: None,
                ends_at: None,
            },
        };
        let (account, ends_at) = match checked {
            Checked::Fine { account, ends_at } => (account, ends_at),
            Checked::SignedOut => return failed(DIDNT_FINISH.into()),
            Checked::Stopped => {
                return failed(format!("{name} is being signed in on that computer."));
            }
            Checked::Unknown => {
                afar.change_known(agent, |known| known.out = Some(Out::Says));
                return failed(format!(
                    "{name} doesn\u{2019}t say which account it is signed in with now. Try again in a moment."
                ));
            }
            Checked::Other {
                was,
                now,
                is_out: true,
            } => return SignInStep::OtherAccount { was, now },
            Checked::Other { now, .. } => {
                return failed(format!(
                    "{name} is signed in as {now} now, not as before, and couldn\u{2019}t be signed out again. Sign it out on that computer."
                ));
            }
        };
        if (afar.known(agent)).is_none_or(|known| known.is_signed_out_here) {
            return failed(DIDNT_FINISH.into());
        }
        // A key it had would still count. Before anything that waited is sent.
        if let Err(err) = core.keys.forget_own(agent) {
            return failed(format!(
                "It is signed in, but still uses its API key, which couldn\u{2019}t be removed: {err}."
            ));
        }
        afar.change_known(agent, |known| {
            if let Some(account) = &account {
                known.set(account);
            }
            known.ends_at = ends_at;
            known.out = None;
        });
        core.account_changed(agent);
        // What has nothing to do still knows it was signed out.
        core.rest_all(agent).await;
        SignInStep::Done { account }
    }
}

/// What `claude auth status` says. Nothing of it is logged.
async fn claudes(program: &Path, env: &HashMap<String, String>) -> Option<Whose> {
    let mut command = tokio::process::Command::new(program);
    command
        .args(["auth", "status"])
        .env_clear()
        .envs(env)
        .stdin(std::process::Stdio::null());
    crate::in_no_project(command.as_std_mut(), env);
    let said = loft_harness::process::output_within(&mut command, SAYS_WITHIN).await;
    read_claudes(&said.ok()??.stdout)
}

fn read_claudes(said: &[u8]) -> Option<Whose> {
    let said: serde_json::Value = serde_json::from_slice(said).ok()?;
    if !said["loggedIn"].as_bool()? {
        return Some(Whose::Nobodys);
    }
    let account = said["email"].as_str().unwrap_or_default();
    let account = loft_harness::modes::line(account, LONGEST_ACCOUNT);
    // As text, or as seconds or milliseconds since 1970.
    let ends_at = match &said["loginExpiresAt"] {
        serde_json::Value::String(at) => chrono::DateTime::parse_from_rfc3339(at)
            .ok()
            .map(|at| at.timestamp_millis() as f64 / 1000.0),
        at => (at.as_f64().filter(|at| *at > 0.0)).map(|at| match at > 1e11 {
            true => at / 1000.0,
            false => at,
        }),
    };
    // (An API key in the environment is nobody's account.)
    if account.is_empty()
        && said["authMethod"]
            .as_str()
            .is_some_and(|by| by != "claude.ai")
    {
        return None;
    }
    Some(Whose::Theirs {
        account: Some(account).filter(|account| !account.is_empty()),
        ends_at,
    })
}

#[cfg(all(test, unix))]
#[path = "sign_ins_afar_tests.rs"]
mod tests;
