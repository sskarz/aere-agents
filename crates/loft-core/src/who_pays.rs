// Changed for Aere Agents: new here.
//! What pays for a chat, as its agent says it ([`Pay`]). It stands on each
//! of an agent's models. A chat's own session may say something else: its
//! project's settings can bring another key, and a session goes on with what
//! it started with after somebody signed in to another account. That counts
//! for this chat alone.

use crate::{Core, CoreResult, harness_config, lock};
use loft_protocol::{
    ErrorBody, ErrorCode, Event, HarnessId, ModelInfo, Pay, PayKind, Response, ThreadId,
};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// What an agent said is asked again after that long, when one of its
/// sessions starts or says otherwise.
const FRESH_FOR: Duration = Duration::from_secs(5 * 60);
/// And one that didn't answer, after that long.
const SILENT_FOR: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(crate) struct WhoPays(pub(crate) Mutex<Known>);

#[derive(Default)]
pub(crate) struct Known {
    pub(crate) chats: HashMap<ThreadId, Chat>,
    pub(crate) agents: HashMap<HarnessId, Agent>,
}

/// What a chat's session said.
pub(crate) struct Chat {
    agent: HarnessId,
    pay: Option<Pay>,
    /// The session runs.
    pub(crate) is_live: bool,
    /// It is the chat's own, by its project's settings: not what the
    /// agent's account was when it said so. `None`: that wasn't known then.
    is_own: Option<bool>,
}

#[derive(Default)]
pub(crate) struct Agent {
    /// When it was asked last, and whose models it had since.
    asked: Option<(Instant, BTreeSet<String>)>,
    asking: Asking,
    /// Where it goes by the model: what it said of each.
    by_model: HashMap<String, Option<Pay>>,
    /// How often its account or its program changed.
    changed: u64,
    /// Held while it is asked for its models: whoever else wants them waits
    /// for that answer.
    listing: Arc<tokio::sync::Mutex<Option<Listing>>>,
}

/// How the last question for its models went.
pub(crate) struct Listing {
    pub(crate) began: Instant,
    pub(crate) ended: Instant,
    pub(crate) error: Option<ErrorBody>,
}

#[derive(Default, Clone, Copy, PartialEq)]
enum Asking {
    #[default]
    No,
    Yes,
    /// And once more after that: there was a reason to meanwhile.
    Again,
}

impl WhoPays {
    /// The chats where something else pays than `listed`, which its agent's
    /// models say.
    pub(crate) fn chats(
        &self,
        harness: &HarnessId,
        listed: Option<&Pay>,
    ) -> BTreeMap<ThreadId, Option<Pay>> {
        let known = lock(&self.0);
        let of = known.chats.iter();
        let of = of.filter(|(_, chat)| chat.agent == *harness && chat.pay.as_ref() != listed);
        of.map(|(id, chat)| (id.clone(), chat.pay.clone()))
            .collect()
    }

    /// Its account or its program changed. A session that runs goes on with
    /// what it has.
    pub(crate) fn forget_agent(&self, harness: &HarnessId) {
        let mut known = lock(&self.0);
        let agent = known.agents.entry(harness.clone()).or_default();
        agent.changed += 1;
        agent.asked = None;
        agent.by_model.clear();
        known
            .chats
            .retain(|_, chat| chat.agent != *harness || chat.is_live || chat.is_own == Some(true));
    }

    pub(crate) fn forget_chat(&self, id: &ThreadId) {
        lock(&self.0).chats.remove(id);
    }

    /// The chat's session ended. What it said, if that doesn't count any
    /// more.
    fn session_over(&self, id: &ThreadId) -> Option<(HarnessId, Option<Pay>)> {
        let mut known = lock(&self.0);
        let chat = known.chats.get_mut(id)?;
        chat.is_live = false;
        if chat.is_own == Some(true) {
            return None;
        }
        let chat = known.chats.remove(id)?;
        Some((chat.agent, chat.pay))
    }

    /// Whether the chat's session said that a key pays for it.
    pub(crate) fn is_by_key(&self, id: &ThreadId) -> bool {
        let known = lock(&self.0);
        let pay = known.chats.get(id).and_then(|chat| chat.pay.as_ref());
        pay.is_some_and(|pay| pay.kind == PayKind::Key)
    }

    pub(crate) fn changed(&self, harness: &HarnessId) -> u64 {
        lock(&self.0).agents.get(harness).map_or(0, |a| a.changed)
    }

    pub(crate) fn listing(&self, harness: &HarnessId) -> Arc<tokio::sync::Mutex<Option<Listing>>> {
        let mut known = lock(&self.0);
        let agent = known.agents.entry(harness.clone()).or_default();
        agent.listing.clone()
    }

    /// The models of `harness` say this now.
    fn listed(&self, harness: &HarnessId, listed: &Option<Pay>) {
        let mut known = lock(&self.0);
        known.chats.retain(|_, chat| {
            if chat.agent != *harness {
                return true;
            }
            if chat.pay == *listed {
                chat.is_own = Some(false);
                return chat.is_live;
            }
            chat.is_own.get_or_insert(true);
            true
        });
    }

    /// Put on `models` what was said of them, where it goes by the model.
    pub(crate) fn say(&self, harness: &HarnessId, models: &mut [ModelInfo]) {
        let known = lock(&self.0);
        let said = known.agents.get(harness).map(|agent| &agent.by_model);
        for model in models {
            model.pay = said.and_then(|said| said.get(&model.id)?.clone());
        }
    }

    /// Restore disk-cached per-model pay tags on a warm boot, preserving the
    /// original freshness timestamp so restoring never extends `FRESH_FOR`.
    pub(crate) fn restore_cached(
        &self,
        harness: &HarnessId,
        models: &[ModelInfo],
        by_model: HashMap<String, Option<Pay>>,
        pays_age: Option<Duration>,
    ) {
        let mut known = lock(&self.0);
        let agent = known.agents.entry(harness.clone()).or_default();
        agent.by_model = by_model;
        if let Some(age) = pays_age.filter(|age| *age < FRESH_FOR)
            && let Some(recorded) = Instant::now().checked_sub(age)
        {
            agent.asked = Some((recorded, groups(models)));
        }
    }
}

/// Whose models these are.
fn groups(models: &[ModelInfo]) -> BTreeSet<String> {
    models.iter().filter_map(|m| m.group.clone()).collect()
}

/// Whether the variable `name` says which program an agent is, or with what
/// it signs in. (Others differ with every shell.)
pub(crate) fn decides(name: &str) -> bool {
    let ends = ["_KEY", "_KEY_ID", "_TOKEN"];
    let starts = ["ANTHROPIC_", "CLAUDE_CODE_USE_", "OPENCODE_"];
    name == "PATH"
        || ends.iter().any(|end| name.ends_with(end))
        || starts.iter().any(|start| name.starts_with(start))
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
        let pay = pay.map(|pay| self.with_source(harness, pay));
        let listed = self.listed_pay(harness);
        let is_other = listed.as_ref().is_some_and(|listed| *listed != pay);
        // (What only a session said of its models isn't of an account.)
        let is_listed = lock(&self.models_listed).contains(harness.as_str());
        let changed = {
            let mut known = lock(&self.who_pays.0);
            let before = known.chats.insert(
                id.clone(),
                Chat {
                    agent: harness.clone(),
                    pay: pay.clone(),
                    is_live: true,
                    is_own: (is_listed && listed.is_some()).then_some(is_other),
                },
            );
            // What was shown for it until now.
            let before = match before {
                Some(chat) if chat.agent == *harness => Some(chat.pay),
                _ => listed,
            };
            before.as_ref() != Some(&pay)
        };
        if changed {
            self.models_changed(harness);
        }
        // Somebody may have signed in to another account meanwhile: ask, at
        // once if the chat didn't say this before.
        let by_model = self.harness(harness).is_none_or(|h| h.pays_by_model());
        if is_other && !by_model && self.may_ask(harness, changed) {
            let (core, harness) = (self.clone(), harness.clone());
            tokio::spawn(async move {
                loop {
                    let _ = core.list_models(&harness, true).await;
                    if core.asked(&harness) {
                        break;
                    }
                }
            });
        }
    }

    /// The session of the chat `id` ended: the next one starts with the
    /// account as it is then.
    pub(crate) fn session_pays_no_more(&self, id: &ThreadId) {
        if let Some((harness, pay)) = self.who_pays.session_over(id)
            && self
                .listed_pay(&harness)
                .is_some_and(|listed| listed != pay)
        {
            self.models_changed(&harness);
        }
    }

    pub(crate) fn chats_pay(&self, harness: &HarnessId) -> BTreeMap<ThreadId, Option<Pay>> {
        match self.listed_pay(harness) {
            Some(listed) => self.who_pays.chats(harness, listed.as_ref()),
            None => BTreeMap::new(),
        }
    }

    /// The models of `harness` were listed anew.
    pub(crate) fn models_say_who_pays(&self, harness: &HarnessId) {
        if let Some(listed) = self.listed_pay(harness) {
            self.who_pays.listed(harness, &listed);
        }
    }

    /// A key that the person gave the agent in Settings, or Aere for it, isn't
    /// their shell's.
    pub(crate) fn with_source(&self, harness: &HarnessId, pay: Pay) -> Pay {
        let config = harness_config(&self.config(), harness);
        match &pay.variable {
            Some(name)
                if config.env.contains_key(name) || self.keys.gives(harness, name, &self.env()) =>
            {
                Pay {
                    variable: None,
                    ..pay.saved_in("Aere")
                }
            }
            _ => pay,
        }
    }

    /// Whether to ask `harness` now: not while it is asked already, and not
    /// soon after, unless it has models of somebody new, or `anyway`.
    fn may_ask(&self, harness: &HarnessId, anyway: bool) -> bool {
        let groups = groups(&self.known_models(harness));
        let mut known = lock(&self.who_pays.0);
        let agent = known.agents.entry(harness.clone()).or_default();
        let fresh = (agent.asked.as_mut()).filter(|(at, _)| at.elapsed() < FRESH_FOR);
        let all = match fresh {
            Some((_, had)) if groups.is_subset(had) && !anyway => return false,
            // Those of before too, or sessions of two projects ask in turns.
            Some((_, had)) => had.union(&groups).cloned().collect(),
            None => groups,
        };
        agent.asked = Some((Instant::now(), all));
        if agent.asking != Asking::No {
            agent.asking = Asking::Again;
            return false;
        }
        agent.asking = Asking::Yes;
        true
    }

    /// It answered. `false`: ask it once more.
    fn asked(&self, harness: &HarnessId) -> bool {
        let mut known = lock(&self.who_pays.0);
        let agent = known.agents.entry(harness.clone()).or_default();
        let is_done = agent.asking != Asking::Again;
        agent.asking = if is_done { Asking::No } else { Asking::Yes };
        is_done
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
                // It isn't started twice at a time, here or for its limits.
                let turn = core.plan_use.start(&harness).await;
                let asks_plan = core.plan_use.is_wanted(&harness);
                let began = Instant::now();
                let before = core.who_pays.changed(&harness);
                let mut models = core.known_models(&harness);
                let (env, binary) = core.asked_with(&harness).await;
                let probe_key = core.probe_key_for(&harness, &env);
                // Move the global probe permit into the blocking worker so
                // cancellation can never release it while the CLI still runs.
                let permit = core.cli_probes.acquire().await;
                let agent = agent.clone();
                // (One that doesn't answer leaves nothing of last time's:
                // better no tag than an old one.)
                let said = tokio::task::spawn_blocking(move || {
                    let more = agent.say_who_pays(&env, binary, &mut models)?;
                    anyhow::Ok((models, more, permit))
                })
                .await;
                let mut more = None;
                let mut held_permit = None;
                let said = match said {
                    Ok(Ok((models, asks, permit))) => {
                        more = asks;
                        held_permit = Some(permit);
                        Some(models)
                    }
                    Ok(Err(err)) => {
                        tracing::warn!(agent = %harness, "who pays: {err:#}");
                        None
                    }
                    Err(err) => {
                        tracing::warn!(agent = %harness, "who pays: {err}");
                        None
                    }
                };
                core.put_pays(&harness, probe_key.as_ref(), said, before);
                if let Some(more) = more {
                    core.ask_plan_too(&harness, more, asks_plan, began, (turn, held_permit))
                        .await;
                }
                if core.asked(&harness) {
                    break;
                }
            }
        });
    }

    /// The program that said what pays still runs: `more` asks it how much of
    /// its plan is used, if that `is_wanted`, and ends it.
    async fn ask_plan_too(
        &self,
        harness: &HarnessId,
        more: loft_harness::AskPlan,
        is_wanted: bool,
        began: Instant,
        turn: impl Send + Sync + 'static,
    ) {
        // (Also until the answer is kept: whoever is next in line looks there
        // before they start it once more.)
        let turn = Arc::new(turn);
        let until_it_ends = turn.clone();
        let said = tokio::task::spawn_blocking(move || {
            let _turn = until_it_ends;
            is_wanted.then(more)
        });
        let said = match said.await {
            Ok(None) => return,
            Ok(Some(said)) => said.map_err(|err| format!("{err:#}")),
            Err(err) => Err(err.to_string()),
        };
        let said = said.map_err(|err| ErrorBody::new(ErrorCode::Harness, err));
        if self.keep_answer(harness, said, began).is_none() {
            self.plan_use.want(harness);
        }
        drop(turn);
    }

    #[cfg(test)]
    pub(crate) fn is_asking_who_pays(&self) -> bool {
        let known = lock(&self.who_pays.0);
        known.agents.values().any(|a| a.asking != Asking::No)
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
        (self.env_with_keys(harness, &env, &config), binary)
    }

    /// `said`: nothing if it didn't answer. `asked_at`: the account it was asked with ([`WhoPays::changed`]). If
    /// somebody signed in or out meanwhile, whoever lists the models next has
    /// it asked again.
    fn put_pays(
        &self,
        harness: &HarnessId,
        probe_key: Option<&crate::cli_probe::ProbeKey>,
        said: Option<Vec<ModelInfo>>,
        asked_at: u64,
    ) {
        let said = said.map(|said| {
            let said = said.into_iter();
            let said = said.map(|m| (m.id, m.pay.map(|pay| self.with_source(harness, pay))));
            said.collect::<Vec<_>>()
        });
        let (changed, persisted) = {
            let mut all = lock(&self.models);
            let persisted = {
                let mut known = lock(&self.who_pays.0);
                let agent = known.agents.entry(harness.clone()).or_default();
                if agent.changed != asked_at {
                    return;
                }
                match said {
                    Some(said) => {
                        agent.by_model.extend(said);
                        Some(agent.by_model.clone())
                    }
                    None => {
                        agent.by_model.clear();
                        if let Some((at, _)) = &mut agent.asked {
                            let sooner = FRESH_FOR - SILENT_FOR;
                            *at = at.checked_sub(sooner).unwrap_or(*at);
                        }
                        None
                    }
                }
            };
            let models = all.get_mut(harness.as_str());
            let changed = models.is_some_and(|models| {
                let before = models.clone();
                self.who_pays.say(harness, models);
                look_different(&before, models)
            });
            (changed, persisted)
        };
        if let (Some(key), Some(by_model)) = (probe_key, persisted) {
            self.cli_probes.put_pays(harness, key, &by_model);
        }
        if changed {
            self.models_changed(harness);
        }
    }

    /// The models as an agent may see them: not what the person pays with.
    pub(crate) async fn models_for_agent(
        self: &Arc<Self>,
        harness: &HarnessId,
    ) -> CoreResult<Response> {
        let mut answer = self.list_models(harness, false).await?;
        if let Response::Models { models, chats, .. } = &mut answer {
            chats.clear();
            for model in models {
                model.pay = None;
            }
        }
        Ok(answer)
    }
}
