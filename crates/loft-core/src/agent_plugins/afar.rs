// Changed for Aere Agents: new here.
//! What the person's iPhone may do with what their agents here have for all
//! of their chats (`docs/who-may.md`): see it, and switch, update or remove
//! one of them.
//!
//! What brings something new onto this computer, a sign-in and a key have no
//! function here. An update that would do more by itself than the version
//! that is here says so first, and is only done once the person was told
//! exactly that. Claude Code and Codex fetch it themselves then: what came
//! is held to what was looked at (`adding.rs`).

use super::changes::{OTHER_VERSION, Work, mark_of};
use super::page::{Got, Shown, brings_others};
use super::*;
use aere_kit::Contents;
use loft_protocol::agent_rows::{self, Items, One, RowChange};

impl Core {
    /// One agent's, read first as `read` says. [`AgentRead::Once`] waits
    /// for that.
    pub async fn device_agent(
        self: &Arc<Self>,
        agent: HarnessId,
        mut read: AgentRead,
    ) -> CoreResult<AgentHas> {
        if self.is_used(&agent) {
            match read {
                AgentRead::Once => {
                    // (After whatever is being done to it.)
                    let turn = self.turn_of(&agent);
                    let _mine = turn.lock().await;
                    let phase = self.see(&agent, |seen| seen.phase.clone());
                    if matches!(phase, AgentPhase::Idle | AgentPhase::Loading) {
                        self.read_now(&agent, true).await;
                        self.look_at_market(&agent);
                    }
                    read = AgentRead::No;
                }
                AgentRead::Again => {
                    let is_new = |at: Instant| at.elapsed() < JUST_NOW;
                    read = self.see(&agent, |seen| match seen.afar_at.is_some_and(is_new) {
                        true => AgentRead::Lately,
                        false => {
                            seen.afar_at = Some(Instant::now());
                            AgentRead::Again
                        }
                    });
                }
                AgentRead::No | AgentRead::Lately => {}
            }
        }
        match self.look_at_agent(agent, read).await? {
            Response::AgentHas { has } => Ok(*has),
            _ => Err(crate::internal("no answer about an agent")),
        }
    }

    /// Those that the person has Aere use.
    pub fn device_plugin_agents(&self) -> Vec<HarnessId> {
        let agents = AGENTS.map(|id| HarnessId(id.into())).into_iter();
        agents.filter(|agent| self.is_used(agent)).collect()
    }

    /// What all of them have, once each.
    pub(crate) async fn device_items(self: &Arc<Self>) -> CoreResult<Items> {
        let core = self.clone();
        let work = move || {
            let all = AGENTS.map(|id| core.all_of_agent(&HarnessId(id.into())));
            Items::of(|agent| all.iter().find(|has| has.agent == *agent))
        };
        tokio::task::spawn_blocking(work)
            .await
            .map_err(crate::internal)
    }

    /// `Some`: nothing was done, the person has to be told that first.
    /// `is_over`: the phone isn't allowed here any more. What wasn't begun
    /// at the agent by then isn't done: that is [`ErrorCode::Stopped`].
    pub async fn change_device_agent(
        self: &Arc<Self>,
        agent: HarnessId,
        item: AgentItem,
        change: RowChange,
        is_over: Arc<AtomicBool>,
    ) -> CoreResult<Option<String>> {
        // (It runs to its end, also when nobody waits for it any more.)
        let (core, changing) = (self.clone(), self.board.begins());
        let work = tokio::spawn(async move {
            let _changing = changing;
            core.change_from_afar(&agent, item, change, is_over).await
        });
        let done = work.await.map_err(crate::internal)?;
        done.map_err(|why| match &*why.0 {
            OUT => ErrorBody::new(ErrorCode::Stopped, OUT),
            _ => refused(why.0),
        })
    }

    async fn change_from_afar(
        self: &Arc<Self>,
        agent: &HarnessId,
        item: AgentItem,
        change: RowChange,
        is_over: Arc<AtomicBool>,
    ) -> Said<Option<String>> {
        self.check_used(agent)?;
        // (Aere was started again since the phone read it.)
        let has = self.device_agent(agent.clone(), AgentRead::Once).await;
        let has = has.map_err(|err| Refusal(err.message))?;
        let name = crate::forks::harness_display(agent);
        match has.phase {
            AgentPhase::Ready => {}
            AgentPhase::Failed { why } => return no(why),
            _ => return no(format!("{name} isn’t on that machine.")),
        }
        let Some(one) = agent_rows::all(&has).find(|one| one.item() == item) else {
            return match change {
                // (Removed already is what was asked.)
                RowChange::Remove => Ok(None),
                _ => no(format!("{name} doesn’t have that any more.")),
            };
        };
        let id = match &item {
            AgentItem::Plugin { id } => id.clone(),
            _ => String::new(),
        };
        let updating = UnderWay::Busy(AgentBusy::Updating { item: item.clone() });
        let (mark, work) = match change {
            RowChange::Turn(is_on) => match one.is_on() {
                None => return no(format!("{name} has no switch for that.")),
                Some(now) if now == is_on => return Ok(None),
                Some(_) => (UnderWay::Turn(item.clone(), is_on), Work::Turn(item, is_on)),
            },
            RowChange::Remove if !one.can_remove() => {
                return no("Remove that on that machine itself.");
            }
            RowChange::Remove => {
                let mark = AgentBusy::Removing { item: item.clone() };
                (UnderWay::Busy(mark), Work::Remove(item))
            }
            RowChange::Update { to, knows } => {
                let One::Plugin(plugin) = one else {
                    return Ok(None);
                };
                match &plugin.update {
                    None if plugin.version.as_ref() == Some(&to) => return Ok(None),
                    // (Its marketplace may not have been read yet.)
                    None => {
                        return no(format!(
                            "{name} has no newer version for it now. Try again."
                        ));
                    }
                    Some(newer) if *newer != to => return no(OTHER_VERSION),
                    Some(_) => {}
                }
                // (One of OpenCode's isn't looked into here either.)
                if plugin.marketplace.as_deref() == Some("npm") {
                    (updating, Work::Update(id.clone(), Some(to)))
                } else {
                    let (core, of, plugin) = (self.clone(), agent.clone(), plugin.clone());
                    let over = is_over.clone();
                    let look = move || core.newer_files(&of, &plugin, &to, knows, &over);
                    let looked = aside(look).await.map_err(|err| Refusal(err.message))?;
                    if is_over.load(Ordering::SeqCst) {
                        return no(OUT);
                    }
                    match looked? {
                        Newer::Asks(more) => return Ok(Some(more)),
                        Newer::Files(shown) => (updating, Work::AddLooked(shown)),
                    }
                }
            }
        };
        let of = agent.clone();
        let turns_on = matches!(work, Work::Turn(_, true));
        let first = move |core: &Arc<Core>| {
            if is_over.load(Ordering::SeqCst) {
                return no(OUT);
            }
            // (It was turned off here, and its page says why.)
            if turns_on && core.was_held(&of, &id) {
                return no(HELD);
            }
            Ok(())
        };
        let done = self.works(agent, Some(mark), work, Some(Box::new(first)));
        done.await.map(|_| None)
    }

    /// The files of `plugin`'s version `to`, unless they do more by
    /// themselves than the ones here and the person wasn't told exactly
    /// that. Blocking.
    fn newer_files(
        self: &Arc<Self>,
        agent: &HarnessId,
        plugin: &loft_protocol::AgentPlugin,
        to: &str,
        knows: Option<String>,
        is_over: &AtomicBool,
    ) -> Said<Newer> {
        let cards = self.shop.get().map(|shop| shop.markets.cards());
        let cards = cards.as_ref().map_or(&[][..], |cards| &cards[..]);
        let gone = || Refusal("Its marketplace doesn’t have it any more.".into());
        let (card, offer) = card_of(cards, &plugin.id, agent).ok_or_else(gone)?;
        if newer(plugin, offer).as_deref() != Some(to) {
            return no(OTHER_VERSION);
        }
        let new = self.whole(offer, &|| is_over.load(Ordering::SeqCst))?;
        if new.contents.has_others() {
            return no(brings_others(&crate::forks::harness_display(agent)));
        }
        // (Where what is here can't be read, or was never agreed to, all of
        // it is said. So is what only the marketplace says: whether it said
        // so of the one here isn't known.)
        let old = match self.was_held(agent, &plugin.id) {
            true => None,
            false => self.own_copy(plugin, agent, None).ok(),
        };
        let old = old.map_or_else(Contents::default, |old| old.contents);
        if let Some(more) = new.contents.more_than(&old) {
            let more = words::more_there(&more);
            if more.len() > MOST_TOLD {
                return no("It does more than fits here. Update it on that machine.");
            }
            // (The words are the same for some that aren't.)
            let told = (to.to_owned(), mark_of(&new.contents));
            let plugin = (agent.clone(), plugin.id.clone());
            let was = lock(&self.board.told).insert(plugin, told.clone());
            if was != Some(told) || knows.as_ref() != Some(&more) {
                return Ok(Newer::Asks(more));
            }
        }
        Ok(Newer::Files(Shown {
            card: card.id.clone(),
            has: Some(plugin.id.clone()),
            id: plugin.id.clone(),
            got: Arc::new(Got {
                files: new.files,
                contents: new.contents,
            }),
            manifest: offer.manifest.clone(),
        }))
    }

    /// The picture that a marketplace, or a plugin of `project`, has at
    /// `logo`.
    pub async fn device_picture(
        self: &Arc<Self>,
        project: Option<&ProjectId>,
        logo: String,
    ) -> Option<Vec<u8>> {
        let picture = match project {
            Some(project) => self.plugin_icon(project, logo).await,
            None => self.agent_plugin_icon(logo).await,
        };
        match picture {
            Ok(Response::PluginIcon { data }) => data.map(|data| data.0),
            _ => None,
        }
    }
}

enum Newer {
    /// What the person has to be told first.
    Asks(String),
    Files(Shown),
}

/// What was read so shortly ago is new enough for a phone that asks.
const JUST_NOW: Duration = Duration::from_secs(10);
/// More than anybody reads before they say yes.
const MOST_TOLD: usize = 4_000;
const OUT: &str = "That phone isn’t allowed here any more.";
const HELD: &str = "It does more than its page said when it came. Turn it on on that machine.";
