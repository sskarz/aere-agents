// Changed for Aere Agents: new here.
//! What pays for a chat, as its agent says it ([`Pay`]). It stands on each
//! of an agent's models. A chat's own session may say something else: its
//! project's settings can bring another key. That is kept beside them for as
//! long as the engine runs, and goes once the agent's own account is asked
//! about again and is the same.

use crate::{Core, CoreResult, agent_env, harness_config, lock};
use loft_protocol::{Event, HarnessId, ModelInfo, Pay, Response, ThreadId};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// What an agent said is asked again after that long, when one of its
/// sessions starts or says otherwise.
const FRESH_FOR: Duration = Duration::from_secs(5 * 60);

#[derive(Default)]
pub(crate) struct WhoPays(Mutex<Known>);

#[derive(Default)]
struct Known {
    /// Chats where something else pays than its agent's models say.
    chats: HashMap<ThreadId, (HarnessId, Option<Pay>)>,
    /// When an agent was asked last, and whose models it had then.
    asked: HashMap<HarnessId, (Instant, BTreeSet<String>)>,
    /// Agents that are being asked.
    asking: BTreeSet<String>,
}

impl WhoPays {
    pub(crate) fn chats(&self, harness: &HarnessId) -> BTreeMap<ThreadId, Option<Pay>> {
        let known = lock(&self.0);
        let of = known
            .chats
            .iter()
            .filter(|(_, (agent, _))| agent == harness);
        of.map(|(id, (_, pay))| (id.clone(), pay.clone())).collect()
    }

    pub(crate) fn forget_agent(&self, harness: &HarnessId) {
        let mut known = lock(&self.0);
        known.chats.retain(|_, (agent, _)| agent != harness);
        known.asked.remove(harness);
    }

    pub(crate) fn forget_chat(&self, id: &ThreadId) {
        lock(&self.0).chats.remove(id);
    }
}

/// Whose models these are.
fn groups(models: &[ModelInfo]) -> BTreeSet<String> {
    models.iter().filter_map(|m| m.group.clone()).collect()
}

/// What a picker shows of them, but for which one is in use.
pub(crate) fn look_different(one: &[ModelInfo], other: &[ModelInfo]) -> bool {
    let shown = |m: &ModelInfo| (m.id.clone(), m.display_name.clone(), m.pay.clone());
    !one.iter().map(shown).eq(other.iter().map(shown))
}

impl Core {
    /// The models of `harness`, or what pays for them, changed.
    pub(crate) fn models_changed(&self, harness: &HarnessId) {
        let harness = harness.clone();
        if let Err(err) = self.commit(vec![Event::ModelsChanged { harness }]) {
            tracing::warn!(err = %err.message, "windows don't hear of other models");
        }
    }

    /// What pays for every model of `harness`, where that is one thing. The
    /// outer `None`: its models aren't known.
    fn listed_pay(&self, harness: &HarnessId) -> Option<Option<Pay>> {
        let models = lock(&self.models);
        let models = models.get(harness.as_str())?;
        Some(models.first()?.pay.clone())
    }

    /// The session of the chat `id` said what pays for it.
    pub(crate) fn session_pays(
        self: &Arc<Self>,
        id: &ThreadId,
        harness: &HarnessId,
        pay: Option<Pay>,
    ) {
        let listed = self.listed_pay(harness);
        let is_other = listed.as_ref() != Some(&pay);
        let changed = {
            let mut known = lock(&self.who_pays.0);
            let now = is_other.then(|| (harness.clone(), pay));
            let changed = known.chats.get(id) != now.as_ref();
            match now {
                Some(now) => known.chats.insert(id.clone(), now),
                None => known.chats.remove(id),
            };
            changed
        };
        // (Before its models are known, nobody shows what pays for them.)
        if listed.is_none() {
            return;
        }
        if changed {
            self.models_changed(harness);
        }
        if is_other && self.may_ask(harness, false) {
            // Somebody may have signed in to another account meanwhile.
            let (core, harness) = (self.clone(), harness.clone());
            tokio::spawn(async move {
                let _ = core.list_models(&harness, true).await;
                core.asked(&harness);
            });
        }
    }

    /// Chats that say the same as the models do now need no word of their own.
    pub(crate) fn chats_pay_as_listed(&self, harness: &HarnessId) {
        let Some(listed) = self.listed_pay(harness) else {
            return;
        };
        let mut known = lock(&self.who_pays.0);
        known
            .chats
            .retain(|_, (agent, pay)| agent != harness || *pay != listed);
    }

    /// Whether to ask `harness` now: not while it is asked already, and not
    /// soon after, unless it has models of somebody new, or `anyway`.
    fn may_ask(&self, harness: &HarnessId, anyway: bool) -> bool {
        let groups = lock(&self.models)
            .get(harness.as_str())
            .map(|models| groups(models))
            .unwrap_or_default();
        let mut known = lock(&self.who_pays.0);
        let is_fresh = known
            .asked
            .get(harness)
            .is_some_and(|(at, had)| at.elapsed() < FRESH_FOR && groups.is_subset(had));
        if (is_fresh && !anyway) || !known.asking.insert(harness.0.clone()) {
            return false;
        }
        known
            .asked
            .insert(harness.clone(), (Instant::now(), groups));
        true
    }

    fn asked(&self, harness: &HarnessId) {
        lock(&self.who_pays.0).asking.remove(harness.as_str());
    }

    /// Ask an agent whose models come from several companies what pays for
    /// each. The models are there already; this comes to them later.
    pub(crate) fn ask_who_pays(self: &Arc<Self>, harness: &HarnessId, anyway: bool) {
        let Some(agent) = self.harness(harness).filter(|agent| agent.pays_by_model()) else {
            return;
        };
        if !self.may_ask(harness, anyway) {
            return;
        }
        let (core, harness) = (self.clone(), harness.clone());
        tokio::spawn(async move {
            loop {
                let before = core.forgotten.load(Ordering::Relaxed);
                let mut models = core.known_models(&harness);
                let (env, binary) = core.asked_with(&harness).await;
                let agent = agent.clone();
                let said = tokio::task::spawn_blocking(move || {
                    agent.say_who_pays(&env, binary, &mut models)?;
                    anyhow::Ok(models)
                })
                .await;
                // Somebody signed in or out meanwhile.
                if core.forgotten.load(Ordering::Relaxed) != before {
                    continue;
                }
                match said {
                    Ok(Ok(models)) => core.put_pays(&harness, models),
                    Ok(Err(err)) => tracing::warn!(agent = %harness, "who pays: {err:#}"),
                    Err(err) => tracing::warn!(agent = %harness, "who pays: {err}"),
                }
                break;
            }
            core.asked(&harness);
        });
    }

    #[cfg(test)]
    pub(crate) fn is_asking_who_pays(&self) -> bool {
        !lock(&self.who_pays.0).asking.is_empty()
    }

    pub(crate) fn known_models(&self, harness: &HarnessId) -> Vec<ModelInfo> {
        let models = lock(&self.models);
        models.get(harness.as_str()).cloned().unwrap_or_default()
    }

    /// The environment and the program a harness is asked something with.
    pub(crate) async fn asked_with(
        &self,
        harness: &HarnessId,
    ) -> (HashMap<String, String>, Option<PathBuf>) {
        let env = self.env_async().await;
        let config = harness_config(&self.config(), harness);
        let binary = (config.path != "auto").then(|| PathBuf::from(&config.path));
        (agent_env(&env, &config), binary)
    }

    fn put_pays(&self, harness: &HarnessId, said: Vec<ModelInfo>) {
        let mut said: HashMap<String, Option<Pay>> =
            said.into_iter().map(|m| (m.id, m.pay)).collect();
        let changed = {
            let mut all = lock(&self.models);
            let mut changed = false;
            for model in all.get_mut(harness.as_str()).into_iter().flatten() {
                if let Some(pay) = said.remove(&model.id).filter(|pay| *pay != model.pay) {
                    model.pay = pay;
                    changed = true;
                }
            }
            changed
        };
        if changed {
            self.models_changed(harness);
        }
    }

    /// The models as an agent may see them: not what other chats run on.
    pub(crate) async fn models_for_agent(
        self: &Arc<Self>,
        harness: &HarnessId,
    ) -> CoreResult<Response> {
        let mut answer = self.list_models(harness, false).await?;
        if let Response::Models { chats, .. } = &mut answer {
            chats.clear();
        }
        Ok(answer)
    }
}
