//! How much of its plan each agent has used, as far as it is known here, and
//! which others could go on with a thread. A plan is the account's, so what one
//! thread hears counts for all of them.
//!
//! Nothing here asks by itself: `thread/low_usage.rs` does, when a turn has
//! ended. Another agent is only asked once the thread's own is nearly out, by a
//! program started for the question (`Harness::plan_limits`), which costs no
//! tokens and wakes no agent that rests.

use crate::{Core, agent_env, harness_config, lock, probe_harness_auth, thread_defaults};
use aere_limits::Limit;
use loft_protocol::{HarnessId, Thread};
use loft_store::now_ms;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long an agent counts as used up when it didn't say until when.
const STOPPED_MS: i64 = 60 * 60 * 1000;
/// Antigravity is asked no more often: each question is a program and a
/// conversation of its own, written to the disk.
const ANTIGRAVITY_GAP: Duration = Duration::from_secs(5 * 60);
/// All the other agents together have this long to answer.
const OTHERS_WAIT: Duration = Duration::from_secs(30);

#[derive(Default)]
pub(crate) struct PlanUse {
    said: Mutex<HashMap<String, (Instant, Vec<Limit>)>>,
    /// Agents a limit stopped, and until when: what they say of their plan may
    /// not show that limit.
    stopped: Mutex<HashMap<String, i64>>,
    /// Held while the others are asked, so that several threads that run low
    /// together don't each start every agent.
    asking: tokio::sync::Mutex<()>,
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

impl PlanUse {
    /// `harness` said how much of its plan is used.
    pub(crate) fn heard(&self, harness: &HarnessId, report: &serde_json::Value) {
        let limits = aere_limits::read(report);
        lock(&self.said).insert(harness.to_string(), (Instant::now(), limits));
    }

    /// The limit that ends `harness`'s work with `model` first, as last heard.
    pub(crate) fn fullest(&self, harness: &HarnessId, model: Option<&str>) -> Option<Limit> {
        let said = lock(&self.said);
        aere_limits::fullest(&said.get(harness.as_str())?.1, model, now_ms())
    }

    /// Whether what was heard last is too old to go by.
    pub(crate) fn due(&self, harness: &HarnessId, model: Option<&str>) -> bool {
        let used = self.fullest(harness, model).map(|l| l.used);
        let gap = match harness.as_str() {
            HarnessId::ANTIGRAVITY => aere_limits::good_for(used).max(ANTIGRAVITY_GAP),
            _ => aere_limits::good_for(used),
        };
        lock(&self.said)
            .get(harness.as_str())
            .is_none_or(|(at, _)| at.elapsed() >= gap)
    }

    /// A limit stopped `harness`.
    pub(crate) fn stopped(&self, harness: &HarnessId, resets_at_ms: Option<i64>) {
        let until = resets_at_ms.unwrap_or_else(|| now_ms() + STOPPED_MS);
        lock(&self.stopped).insert(harness.to_string(), until);
    }

    /// `harness` finished a turn: no limit stops it any more.
    pub(crate) fn works(&self, harness: &HarnessId) {
        lock(&self.stopped).remove(harness.as_str());
    }

    fn is_stopped(&self, harness: &HarnessId) -> bool {
        lock(&self.stopped)
            .get(harness.as_str())
            .is_some_and(|until| *until > now_ms())
    }

    /// Everything heard is old.
    #[cfg(test)]
    pub(crate) fn forget(&self) {
        lock(&self.said).clear();
    }
}

impl Core {
    /// The agents that could go on with `thread`, the one with the most left
    /// first: installed, switched on, signed in as far as can be told, not
    /// nearly out themselves and not stopped by a limit.
    pub(crate) async fn others_left(self: &Arc<Self>, thread: &Thread) -> Vec<Other> {
        let _one_at_a_time = self.plan_use.asking.lock().await;
        let until = tokio::time::Instant::now() + OTHERS_WAIT;
        let config = self.config();
        let base_env = self.env_async().await;
        let mut ids: Vec<&String> = self.harnesses.keys().collect();
        ids.sort();
        let mut signed = HashMap::new();
        let mut agents = Vec::new();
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
            let probed = id.clone();
            let auth =
                tokio::task::spawn_blocking(move || probe_harness_auth(&probed, &binary, &env));
            let auth = tokio::time::timeout_at(until, auth).await;
            let signed_in = auth
                .ok()
                .and_then(Result::ok)
                .flatten()
                .map(|a| a.signed_in);
            if signed_in == Some(false) {
                continue;
            }
            // What the thread would run with there
            // (`ThreadActor::set_harness`).
            let used_here = thread
                .harness_sessions
                .get(id)
                .and_then(|s| s.model.clone());
            let model = used_here.or_else(|| thread_defaults(&config, &harness).0);
            let mut known = true;
            if self.plan_use.due(&harness, model.as_deref()) {
                let asked = tokio::time::timeout_at(until, self.plan_limits(&harness, true)).await;
                known = matches!(asked, Ok(Ok(_)));
            }
            let limit = self
                .plan_use
                .fullest(&harness, model.as_deref())
                .filter(|_| known);
            signed.insert(id.clone(), signed_in == Some(true));
            agents.push(aere_limits::Agent {
                id: id.clone(),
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
