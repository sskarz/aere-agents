// Changed for Aere Agents: new here.
//! One key for an agent that has an account otherwise: Claude Code, Codex and
//! Antigravity are signed in with it instead. Each has one of its own, beside
//! OpenCode's for the same service.
//!
//! - **Claude Code** is started with it in `ANTHROPIC_API_KEY`, which it takes
//!   before its own sign-in; that stays, and pays again once the key is gone.
//!   A key or token in the person's shell or in the agent's settings wins.
//! - **Antigravity** is handed it once it runs (`loft_harness::SIGN_IN_KEY`).
//! - **Codex** keeps it itself, where it keeps its sign-in, which it signs out
//!   of ([`Harness::take_key`]). Nothing of it is here; its account says that
//!   there is one.
//!
//! None of them looks whether a key works when it gets one: the service is
//! asked first. Signing in with the account again takes the key away, for the
//! person said by it who is to pay.
//!
//! [`Harness::take_key`]: loft_harness::Harness::take_key

use super::{Keys, Slot, is_set};
use crate::forks::harness_display;
use crate::{Core, CoreResult};
use loft_protocol::{ErrorBody, ErrorCode, HarnessId, KeyService, SecretString, key_service_of};
use std::collections::HashMap;
use std::sync::Arc;

/// What Claude Code signs in with, the first before the second.
const CLAUDES: [&str; 2] = ["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN"];

/// Why a key isn't kept, and whether the person may keep it all the same.
type Not = (String, bool);

impl Slot {
    /// Of an agent that can be signed in with a key.
    pub(super) fn of(agent: &HarnessId) -> Option<Self> {
        match agent.as_str() {
            HarnessId::CLAUDE => Some(Self::Agent(HarnessId::CLAUDE)),
            HarnessId::CODEX => Some(Self::Agent(HarnessId::CODEX)),
            HarnessId::ANTIGRAVITY => Some(Self::Agent(HarnessId::ANTIGRAVITY)),
            _ => None,
        }
    }

    /// Whether its key is kept here. Codex keeps its own.
    pub(super) fn is_here(self) -> bool {
        self != Self::Agent(HarnessId::CODEX)
    }
}

impl Keys {
    /// What `agent` gets of its own key, where `has` is what it is started
    /// with without it.
    pub(super) fn own_of(
        &self,
        agent: &HarnessId,
        has: &HashMap<String, String>,
    ) -> Option<(String, String)> {
        let slot = Slot::of(agent)?;
        let name = match slot {
            Slot::Agent(HarnessId::CLAUDE) => {
                if CLAUDES.iter().any(|name| is_set(has, name)) {
                    return None;
                }
                CLAUDES[0]
            }
            _ => loft_harness::SIGN_IN_KEY,
        };
        let kept = crate::lock(&self.kept);
        let key = kept.get(&slot)?.key.as_ref()?;
        Some((name.to_owned(), key.expose().to_owned()))
    }

    /// The person signed `agent` in with its account. One that is still being
    /// tried isn't kept either, nor handed over.
    pub(crate) fn forget_own(&self, agent: &HarnessId) -> std::io::Result<()> {
        Slot::of(agent).map_or(Ok(()), |slot| self.remove(slot))
    }
}

impl Core {
    /// Of `agent`, if it can be signed in with a key for `service`.
    fn own_slot(&self, agent: &HarnessId, service: KeyService) -> CoreResult<Slot> {
        let slot = Slot::of(agent).filter(|_| key_service_of(agent) == Some(service));
        let why = "That can't be set there.";
        slot.ok_or_else(|| ErrorBody::new(ErrorCode::BadRequest, why))
    }

    pub(super) async fn add_own_key(
        self: &Arc<Self>,
        agent: &HarnessId,
        service: KeyService,
        key: &SecretString,
        anyway: bool,
    ) -> CoreResult<Result<(), Not>> {
        let slot = self.own_slot(agent, service)?;
        let name = harness_display(agent);
        let no = |why: String| Ok(Err((why, false)));
        if !slot.is_here() && self.harness_bin(agent).is_err() {
            return no(format!("Set up {name} first, then add a key."));
        }
        if let Some(why) = self.setups.why_no_key(agent, &name) {
            return no(why);
        }
        let (round, one) = match self.keys.tried(slot, key, anyway).await {
            Ok(tried) => tried,
            Err(not) => return Ok(Err(not)),
        };
        let done = if slot.is_here() {
            self.keys.keep(round, slot, one)
        } else {
            let wants = || self.keys.is_wanted(round, slot) && !self.setups.is_at(agent);
            match self.has_agent_take(agent, one.key, wants).await {
                None => Err(super::STOPPED.into()),
                // (Not why: that may have the key in it.)
                Some(done) => done.map_err(|()| format!("{name} didn't take the key. Try again.")),
            }
        };
        if done.is_ok() {
            self.setups.has_key_now(agent);
        }
        // (Also after a no: it may have taken it and not said so.)
        self.other_key(agent).await;
        Ok(done.map_err(|why| (why, false)))
    }

    pub(super) async fn remove_own_key(
        self: &Arc<Self>,
        agent: &HarnessId,
        service: KeyService,
    ) -> CoreResult<()> {
        let slot = self.own_slot(agent, service)?;
        if let Some(why) = self.setups.why_no_key(agent, &harness_display(agent)) {
            return Err(ErrorBody::new(ErrorCode::Conflict, why));
        }
        let had = !slot.is_here() || crate::lock(&self.keys.kept).contains_key(&slot);
        // (Also of Codex: one that is still being tried isn't handed over.)
        let mut done = self.keys.remove(slot).map_err(|err| {
            tracing::warn!(%err, "a key wasn't deleted");
        });
        if !slot.is_here() {
            done = self
                .has_agent_take(agent, None, || true)
                .await
                .unwrap_or(done);
        }
        if had {
            self.other_key(agent).await;
        }
        done.map_err(|()| {
            let name = harness_display(agent);
            let why = format!("{name}'s key couldn't be removed. Try again.");
            ErrorBody::new(ErrorCode::Internal, why)
        })
    }

    pub(super) async fn check_own_key(
        &self,
        agent: &HarnessId,
        service: KeyService,
    ) -> CoreResult<()> {
        let slot = self.own_slot(agent, service)?;
        if !slot.is_here() {
            let why = format!("{} gives its key to nobody.", harness_display(agent));
            return Err(ErrorBody::new(ErrorCode::Unsupported, why));
        }
        self.keys.check(slot).await;
        Ok(())
    }

    /// One after the other: two at a time could end with neither's key.
    /// `None`: when its turn came nobody wanted that any more.
    async fn has_agent_take(
        &self,
        agent: &HarnessId,
        key: Option<SecretString>,
        wants: impl Fn() -> bool,
    ) -> Option<Result<(), ()>> {
        let Some(harness) = self.harness(agent) else {
            return Some(Err(()));
        };
        let _turn = self.keys.handing.lock().await;
        let (env, binary) = self.asked_with(agent).await;
        if !wants() {
            return None;
        }
        let asks = move || harness.take_key(&env, binary, key.as_ref());
        Some(match tokio::task::spawn_blocking(asks).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(_)) | Err(_) => {
                tracing::warn!(agent = %agent, "it didn't take a key, or give one up");
                Err(())
            }
        })
    }

    /// Something else pays for `agent` from now on. What is at work ends with
    /// what it began with.
    pub(crate) async fn other_key(&self, agent: &HarnessId) {
        self.sign_ins_afar.key_changed(agent);
        self.plan_use.other_pays(agent);
        self.forget_agent(agent);
        self.rest_all(agent).await;
    }
}
