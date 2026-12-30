// Changed for Aere Agents.
//! How much of its plan each agent has used, as far as it is known here, and
//! which others could go on with a thread. A plan is the account's, so what one
//! thread hears counts for all of them.
//!
//! Nothing here asks by itself: `thread/low_usage.rs` does, when a turn has
//! ended. OpenCode, whose program has to be started for the question, is asked
//! along with what pays where that asks it anyway (`who_pays.rs`). Another
//! agent is only asked once the thread's own is nearly out, by a program started
//! for the question (`Harness::plan_limits`), which costs no tokens and wakes no
//! agent that rests.

use crate::{Core, CoreResult, agent_env, harness_config, lock, probe_harness_auth};
use aere_limits::Limit;
use loft_harness::{SaysPlan, SessionCommand};
use loft_protocol::{HarnessId, Thread, ThreadId};
use loft_store::now_ms;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};

/// How long an agent counts as used up after a limit stopped it, whatever it
/// says of its plan, which may not show that limit. No longer, because it may
/// have been one model's.
const STOPPED_MS: i64 = 60 * 60 * 1000;
/// Antigravity is asked no more often: each question is a program and a
/// conversation of its own, written to the disk.
const ANTIGRAVITY_GAP: Duration = Duration::from_secs(5 * 60);
/// What OpenCode said of its Go plan counts so long for all its chats: each
/// question starts its program.
const GO_GAP: Duration = Duration::from_secs(3 * 60);
/// One it didn't answer (no internet) it may the next time.
const GO_SILENT_GAP: Duration = Duration::from_secs(60);
/// What it said before is shown so long while it doesn't answer.
const GO_HOLDS: Duration = Duration::from_secs(60 * 60);
/// What a card or a page is shown without a question, of any other agent.
const FRESH: Duration = Duration::from_secs(30);
/// A thread's own agent has this long to answer. What comes later still counts
/// for the next time.
const OWN_WAIT: Duration = Duration::from_secs(20);
/// All the other agents together have this long.
const OTHERS_WAIT: Duration = Duration::from_secs(30);
/// Nobody waits for an answer longer than this.
const ANSWER_WAIT: Duration = Duration::from_secs(120);

#[derive(Default)]
pub(crate) struct PlanUse {
    heard: Mutex<HashMap<String, Heard>>,
    /// Agents a limit stopped, and until when.
    stopped: Mutex<HashMap<String, i64>>,
    /// Held while an agent is asked: one question at a time, and whoever
    /// waited goes by its answer.
    asking: Turns,
    /// Whoever holds an agent's has started it to ask.
    starting: Turns,
    /// What an agent was asked before then is of another account, or of
    /// before a reply that failed.
    old: Mutex<HashMap<String, Instant>>,
    /// Since when something else pays for an agent. What runs since before
    /// then goes on with what it began with.
    pays_since: Mutex<HashMap<String, Instant>>,
    /// Agents with a chat that begins on their plan, to be asked where they
    /// are started anyway.
    wanted: Mutex<HashSet<String>>,
    /// Threads a limit stopped where another agent may be about to go on.
    changing: Mutex<HashSet<ThreadId>>,
    /// How many looks at a thread's agent are over.
    #[cfg(test)]
    looks: std::sync::atomic::AtomicUsize,
    /// Whether it is time to try again to go on after a reset, for a test
    /// that can't leave that to the clock.
    #[cfg(test)]
    reset_time: Mutex<Option<bool>>,
}

/// What an agent said of its plan.
#[derive(Default)]
struct Heard {
    limits: Vec<Limit>,
    /// When it was last asked, whether it answered or not.
    asked: Option<Instant>,
    /// It didn't answer that time.
    silent: bool,
}

/// An agent that could go on with a thread.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Other {
    pub harness: HarnessId,
    /// Percent left, if it says.
    pub left: Option<f64>,
    /// It is known to be signed in.
    pub signed_in: bool,
}

/// One at a time for each agent.
type Turns = Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>;

async fn turn_in(turns: &Turns, harness: &HarnessId) -> tokio::sync::OwnedMutexGuard<()> {
    let one = lock(turns).entry(harness.to_string()).or_default().clone();
    one.lock_owned().await
}

impl PlanUse {
    /// Whoever gets this may start `harness` to ask it; the others wait.
    pub(crate) async fn start(&self, harness: &HarnessId) -> tokio::sync::OwnedMutexGuard<()> {
        turn_in(&self.starting, harness).await
    }

    /// A chat of `harness` is on its plan, or was: ask how much is used, if
    /// that isn't known.
    pub(crate) fn want(&self, harness: &HarnessId) {
        if self.due(harness, None) {
            lock(&self.wanted).insert(harness.to_string());
        }
    }

    /// Whether to ask `harness` now that it is started anyway.
    pub(crate) fn is_wanted(&self, harness: &HarnessId) -> bool {
        lock(&self.wanted).remove(harness.as_str()) && self.due(harness, None)
    }

    /// A reply on the plan of `harness` failed: it may be used up since. (One
    /// that didn't answer just now wouldn't either.)
    pub(crate) fn may_be_used_up(&self, harness: &HarnessId) {
        lock(&self.old).insert(harness.to_string(), Instant::now());
        if let Some(heard) = lock(&self.heard).get_mut(harness.as_str())
            && !heard.silent
        {
            heard.asked = None;
        }
    }

    /// Somebody signed in or out there: nothing it said counts any more.
    fn forget_account(&self, harness: &HarnessId) {
        lock(&self.old).insert(harness.to_string(), Instant::now());
        self.works(harness);
        let had = lock(&self.heard).remove(harness.as_str());
        if had.is_some() {
            self.want(harness);
        }
    }

    /// Something else pays for `harness` from now on.
    pub(crate) fn other_pays(&self, harness: &HarnessId) {
        lock(&self.pays_since).insert(harness.to_string(), Instant::now());
    }

    /// Whether a session of `harness` from `began` is still on what paid
    /// before: what it says and what stops it doesn't count for the others.
    pub(crate) fn is_on_former(&self, harness: &HarnessId, began: Instant) -> bool {
        lock(&self.pays_since)
            .get(harness.as_str())
            .is_some_and(|since| began <= *since)
    }

    /// Whether an answer to a question asked at `began` came too late.
    pub(crate) fn is_old(&self, harness: &HarnessId, began: Instant) -> bool {
        lock(&self.old)
            .get(harness.as_str())
            .is_some_and(|old| began <= *old)
    }

    /// `harness` was asked, and said nothing.
    fn silent(&self, harness: &HarnessId) {
        let mut heard = lock(&self.heard);
        let heard = heard.entry(harness.to_string()).or_default();
        heard.asked = Some(Instant::now());
        heard.silent = true;
    }

    /// `harness` said how much of its plan is used.
    pub(crate) fn heard(&self, harness: &HarnessId, report: &serde_json::Value) {
        let heard = Heard {
            limits: aere_limits::read(report),
            asked: Some(Instant::now()),
            silent: false,
        };
        lock(&self.heard).insert(harness.to_string(), heard);
        lock(&self.wanted).remove(harness.as_str());
    }

    /// The limit that ends `harness`'s work with `model` first, as last heard.
    pub(crate) fn fullest(&self, harness: &HarnessId, model: Option<&str>) -> Option<Limit> {
        let heard = lock(&self.heard);
        aere_limits::fullest(&heard.get(harness.as_str())?.limits, model, now_ms())
    }

    /// The same for an agent that could take over. An old answer still tells
    /// that it is nearly out, but not that it has enough.
    fn fullest_now(&self, harness: &HarnessId, model: Option<&str>) -> Option<Limit> {
        let silent = self.is_silent(harness);
        self.fullest(harness, model)
            .filter(|l| !silent || l.is_low())
    }

    fn is_silent(&self, harness: &HarnessId) -> bool {
        let heard = lock(&self.heard);
        heard.get(harness.as_str()).is_some_and(|h| h.silent)
    }

    /// Whether what was heard last is too old to go by. An agent that didn't
    /// answer isn't asked again any sooner.
    fn due(&self, harness: &HarnessId, model: Option<&str>) -> bool {
        let used = self.fullest(harness, model).map(|l| l.used);
        let gap = match harness.as_str() {
            HarnessId::ANTIGRAVITY => aere_limits::good_for(used).max(ANTIGRAVITY_GAP),
            HarnessId::OPENCODE if self.is_silent(harness) => GO_SILENT_GAP,
            HarnessId::OPENCODE => GO_GAP,
            _ => aere_limits::good_for(used),
        };
        lock(&self.heard)
            .get(harness.as_str())
            .and_then(|h| h.asked)
            .is_none_or(|at| at.elapsed() >= gap)
    }

    /// Whoever gets this asks `harness`. `None`: it was asked just now.
    async fn ask(
        &self,
        harness: &HarnessId,
        model: Option<&str>,
    ) -> Option<tokio::sync::OwnedMutexGuard<()>> {
        let one = turn_in(&self.asking, harness).await;
        if !self.due(harness, model) {
            return None;
        }
        let mut heard = lock(&self.heard);
        let heard = heard.entry(harness.to_string()).or_default();
        heard.asked = Some(Instant::now());
        heard.silent = true;
        Some(one)
    }

    /// A limit stopped `harness`.
    pub(crate) fn stopped(&self, harness: &HarnessId, resets_at_ms: Option<i64>) {
        let hour = now_ms() + STOPPED_MS;
        let until = resets_at_ms.map_or(hour, |at| at.min(hour));
        lock(&self.stopped).insert(harness.to_string(), until);
    }

    /// `harness` finished a turn: no limit stops it any more.
    pub(crate) fn works(&self, harness: &HarnessId) {
        lock(&self.stopped).remove(harness.as_str());
    }

    pub(crate) fn is_stopped(&self, harness: &HarnessId) -> bool {
        lock(&self.stopped)
            .get(harness.as_str())
            .is_some_and(|until| *until > now_ms())
    }

    /// Whether another agent may be about to go on with what a limit ended in
    /// `thread`: it isn't over yet.
    pub(crate) fn set_changing(&self, thread: &ThreadId, changing: bool) {
        let mut threads = lock(&self.changing);
        if changing {
            threads.insert(thread.clone());
        } else {
            threads.remove(thread);
        }
    }

    pub(crate) fn is_changing(&self, thread: &ThreadId) -> bool {
        lock(&self.changing).contains(thread)
    }

    pub(crate) fn any_changing(&self) -> bool {
        !lock(&self.changing).is_empty()
    }
}

#[cfg(test)]
impl PlanUse {
    /// Nothing was ever heard.
    pub(crate) fn forget(&self) {
        lock(&self.heard).clear();
    }

    /// Everything heard is old.
    pub(crate) fn grow_old(&self) {
        for heard in lock(&self.heard).values_mut() {
            heard.asked = None;
        }
    }

    pub(crate) fn is_reset_time(&self) -> Option<bool> {
        *lock(&self.reset_time)
    }

    pub(crate) fn set_reset_time(&self, is_time: bool) {
        *lock(&self.reset_time) = Some(is_time);
    }

    pub(crate) fn looked(&self) {
        self.looks.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    pub(crate) fn looks(&self) -> usize {
        self.looks.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// What an agent answered when its program was started to ask it.
#[derive(Clone)]
pub(crate) struct Answer {
    began: Instant,
    ended: Instant,
    said: CoreResult<serde_json::Value>,
    /// What it said before, if it says nothing now. (OpenCode asks its
    /// website, which may be out of reach for a while.) And when it did.
    before: Option<(serde_json::Value, Instant)>,
}

impl Answer {
    /// What a card or a page is told.
    pub(crate) fn told(self) -> CoreResult<serde_json::Value> {
        self.said.or_else(|err| {
            let before = self.before.filter(|(_, at)| at.elapsed() < GO_HOLDS);
            let before = before.and_then(|(said, _)| aere_limits::opencode::still(said, now_ms()));
            before.ok_or(err)
        })
    }

    /// The last thing it did say.
    fn heard(self) -> Option<(serde_json::Value, Instant)> {
        let ended = self.ended;
        self.said.ok().map(|said| (said, ended)).or(self.before)
    }
}

#[cfg(test)]
impl Core {
    /// `time` goes by since agents were last asked.
    pub(crate) fn plans_age(&self, time: Duration) {
        let earlier = |at: &mut Instant| *at = at.checked_sub(time).unwrap();
        for answer in lock(&self.plan_limits).values_mut() {
            earlier(&mut answer.began);
            earlier(&mut answer.ended);
            if let Some((_, at)) = answer.before.as_mut() {
                earlier(at);
            }
        }
        for heard in lock(&self.plan_use.heard).values_mut() {
            heard.asked.as_mut().map(earlier);
        }
    }
}

impl Core {
    /// What `harness` said last, as long as nobody has to ask it again.
    /// `came`: since when somebody waits; what another one was told meanwhile
    /// will do, a failure too.
    pub(crate) fn last_answer(
        &self,
        harness: &HarnessId,
        refresh: bool,
        came: Instant,
    ) -> Option<Answer> {
        let last = lock(&self.plan_limits).get(harness.as_str()).cloned()?;
        if last.said.is_ok() && self.plan_use.is_old(harness, last.began) {
            return None;
        }
        let good_for = match (harness.as_str(), &last.said) {
            (HarnessId::OPENCODE, Ok(_)) => GO_GAP,
            (HarnessId::OPENCODE, Err(_)) => GO_SILENT_GAP,
            (_, Ok(_)) => FRESH,
            (_, Err(_)) => Duration::ZERO,
        };
        let is_new = last.ended > came || (!refresh && last.ended.elapsed() < good_for);
        is_new.then_some(last)
    }

    /// Keep what `harness` answered to a question asked at `began`. `None`: it
    /// doesn't count any more.
    pub(crate) fn keep_answer(
        &self,
        harness: &HarnessId,
        said: CoreResult<serde_json::Value>,
        began: Instant,
    ) -> Option<Answer> {
        // (Whoever makes it old takes it away after that.)
        let mut all = lock(&self.plan_limits);
        if self.plan_use.is_old(harness, began) {
            return None;
        }
        let mut before = None;
        match &said {
            Ok(report) => self.plan_use.heard(harness, report),
            Err(_) if harness.as_str() == HarnessId::OPENCODE => {
                self.plan_use.silent(harness);
                let last = all.remove(harness.as_str());
                before = last.and_then(Answer::heard);
            }
            Err(_) => {}
        }
        let answer = Answer {
            began,
            ended: Instant::now(),
            said,
            before,
        };
        all.insert(harness.as_str().to_owned(), answer.clone());
        Some(answer)
    }

    /// Somebody signed in to `harness` or out of it, or it is another program.
    pub(crate) fn forget_plan(&self, harness: &HarnessId) {
        self.plan_use.forget_account(harness);
        lock(&self.plan_limits).remove(harness.as_str());
    }

    pub(crate) fn says_plan(&self, harness: &HarnessId, model: Option<&str>) -> SaysPlan {
        let agent = self.harness(harness);
        agent.map_or(SaysPlan::NotOf, |agent| agent.says_plan(model))
    }

    /// Have an agent that is started for the question say how much is used, if
    /// that isn't known.
    pub(crate) async fn ask_apart(self: &Arc<Self>, harness: HarnessId, model: Option<String>) {
        let core = self.clone();
        let asked = tokio::spawn(async move {
            if let Some(_one) = core.plan_use.ask(&harness, model.as_deref()).await {
                // `PlanUse::heard` keeps the answer.
                let _ = core.plan_limits(&harness, false).await;
            }
        });
        let _ = tokio::time::timeout(OWN_WAIT, asked).await;
    }

    /// Have a thread's own agent say how much is used, in the session it runs
    /// in, if that isn't known.
    pub(crate) async fn ask_own(
        self: &Arc<Self>,
        harness: HarnessId,
        model: Option<String>,
        session: mpsc::UnboundedSender<SessionCommand>,
        session_began: Instant,
    ) {
        let core = self.clone();
        let asked = tokio::spawn(async move {
            let Some(_one) = core.plan_use.ask(&harness, model.as_deref()).await else {
                return;
            };
            let began = Instant::now();
            let (reply, said) = oneshot::channel();
            let _ = session.send(SessionCommand::Limits { reply });
            // It may end meanwhile.
            drop(session);
            // One that doesn't say drops the question.
            if let Ok(Ok(Ok(report))) = tokio::time::timeout(ANSWER_WAIT, said).await
                && !core.plan_use.is_old(&harness, began)
                && !core.plan_use.is_on_former(&harness, session_began)
            {
                core.plan_use.heard(&harness, &report);
            }
        });
        let _ = tokio::time::timeout(OWN_WAIT, asked).await;
    }

    /// The model `thread` would run with on `harness`, as far as it is known
    /// (`ThreadActor::set_harness`).
    fn model_there(&self, thread: &Thread, harness: &HarnessId) -> Option<String> {
        let used_here = thread
            .harness_sessions
            .get(harness.as_str())
            .and_then(|s| s.model.clone());
        used_here
            .or_else(|| self.defaults_for(thread, harness).0)
            .or_else(|| {
                let models = lock(&self.models);
                let own = models
                    .get(harness.as_str())?
                    .iter()
                    .find(|m| m.is_default)?;
                Some(own.resolved_id.clone().unwrap_or_else(|| own.id.clone()))
            })
    }

    /// The agents that could go on with `thread`, the one with the most left
    /// first: installed, switched on, signed in as far as can be told, not
    /// nearly out themselves and not stopped by a limit. `with_modes`: they are
    /// also asked which modes they offer, if they haven't said yet.
    pub(crate) async fn others_left(
        self: &Arc<Self>,
        thread: &Thread,
        with_modes: bool,
    ) -> Vec<Other> {
        let until = tokio::time::Instant::now() + OTHERS_WAIT;
        let config = self.config();
        let base_env = self.env_async().await;
        let mut ids: Vec<&String> = self.harnesses.keys().collect();
        ids.sort();
        let mut asked = Vec::new();
        for id in ids {
            let harness = HarnessId(id.clone());
            let hcfg = harness_config(&config, &harness);
            if harness == thread.harness
                || id == HarnessId::FAKE
                || !hcfg.enabled
                || self.plan_use.is_stopped(&harness)
            {
                continue;
            }
            let Ok(binary) = self.harness_bin(&harness) else {
                continue;
            };
            let env = agent_env(&base_env, &hcfg);
            let has_key = self.keys.signs_in(&harness, &env);
            let probed = id.clone();
            let auth =
                tokio::task::spawn_blocking(move || probe_harness_auth(&probed, &binary, &env));
            let auth = tokio::time::timeout_at(until, auth).await;
            let signed_in = auth
                .ok()
                .and_then(Result::ok)
                .flatten()
                .map(|a| a.signed_in || has_key);
            if signed_in == Some(false) {
                continue;
            }
            let model = self.model_there(thread, &harness);
            let (core, there, with) = (self.clone(), harness.clone(), model.clone());
            let answer = tokio::spawn(async move {
                if with_modes && core.modes(&there).is_empty() {
                    let _ = core.list_models(&there, false).await;
                }
                let says = core.says_plan(&there, with.as_deref());
                if says != SaysPlan::NotOf
                    && let Some(_one) = core.plan_use.ask(&there, with.as_deref()).await
                {
                    // `PlanUse::heard` keeps the answer.
                    let _ = core.plan_limits(&there, says == SaysPlan::InSession).await;
                }
            });
            asked.push((harness, model, signed_in == Some(true), answer));
        }
        let mut signed = HashMap::new();
        let mut agents = Vec::new();
        for (harness, model, signed_in, answer) in asked {
            let _ = tokio::time::timeout_at(until, answer).await;
            let limit = self.plan_use.fullest_now(&harness, model.as_deref());
            signed.insert(harness.to_string(), signed_in);
            agents.push(aere_limits::Agent {
                id: harness.to_string(),
                left: limit.map(|l| l.left()),
            });
        }
        let ranked = aere_limits::by_most_left(agents).into_iter();
        ranked
            .map(|a| Other {
                signed_in: signed.get(&a.id).copied().unwrap_or(false),
                harness: HarnessId(a.id),
                left: a.left,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn codex() -> HarnessId {
        HarnessId(HarnessId::CODEX.into())
    }

    fn report(used: u8) -> serde_json::Value {
        json!({"rateLimits": {"rateLimits": {"primary": {"usedPercent": used}}}})
    }

    #[tokio::test]
    async fn an_agent_is_asked_once_and_whoever_waited_goes_by_the_answer() {
        let plans = Arc::new(PlanUse::default());
        let asks = plans.ask(&codex(), None).await.expect("nobody asked yet");
        let second = tokio::spawn({
            let plans = plans.clone();
            async move { plans.ask(&codex(), None).await.is_some() }
        });
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        assert!(!second.is_finished());
        plans.heard(&codex(), &report(30));
        drop(asks);
        assert!(!second.await.unwrap());
        assert_eq!(plans.fullest(&codex(), None).unwrap().used, 30.0);
        // Another agent has nothing to do with it.
        assert!(plans.ask(&HarnessId::claude(), None).await.is_some());
    }

    #[tokio::test]
    async fn an_agent_that_does_not_answer_is_not_asked_again_at_once() {
        let plans = PlanUse::default();
        let left = |plans: &PlanUse| plans.fullest_now(&codex(), None).map(|l| l.left());
        assert!(plans.ask(&codex(), None).await.is_some());
        assert!(plans.ask(&codex(), None).await.is_none());
        assert_eq!(left(&plans), None);

        // What it said before no longer shows that it has enough, but still
        // that it hasn't.
        for (used, now) in [(40, None), (99, Some(1.0))] {
            plans.heard(&codex(), &report(used));
            assert_eq!(left(&plans), Some(f64::from(100 - used)));
            plans.grow_old();
            assert!(plans.ask(&codex(), None).await.is_some());
            assert_eq!(left(&plans), now);
        }
    }

    #[test]
    fn a_limit_that_stopped_an_agent_counts_until_it_works_again() {
        let plans = PlanUse::default();
        let (codex, claude) = (codex(), HarnessId::claude());
        for resets in [None, Some(i64::MAX)] {
            plans.stopped(&codex, resets);
            assert!(plans.is_stopped(&codex) && !plans.is_stopped(&claude));
            plans.works(&codex);
            assert!(!plans.is_stopped(&codex));
        }
        // It has reset.
        plans.stopped(&codex, Some(1));
        assert!(!plans.is_stopped(&codex));
        // Another account, or a key: the limit was the old one's.
        plans.stopped(&codex, None);
        plans.stopped(&claude, None);
        plans.forget_account(&codex);
        assert!(!plans.is_stopped(&codex) && plans.is_stopped(&claude));
    }
}
