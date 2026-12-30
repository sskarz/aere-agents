// Changed for Aere Agents: new here.
//! Claude Code and Codex fetch a plugin themselves, a moment after the person
//! was shown what is in it. So it is looked at once more when it is there,
//! and one that does more by itself than its page said is turned off again,
//! and so is one that can't be looked at, or isn't where the agent runs it.
//!
//! What it is held to is written down before it is fetched: when the engine
//! ends before it has looked, it does so when it starts again.

use super::*;
use aere_kit::Contents;
use loft_protocol::AgentPlugin;
use serde::{Deserialize, Serialize};

/// By agent, the plugins that were turned off because they do more than
/// their page said, until the person turned them on here. (A phone has no
/// such page.)
type Held = BTreeMap<HarnessId, BTreeSet<String>>;

const ENDED: &str = "Aere ended before it could look at it.";

/// One that an agent is about to fetch.
#[derive(Serialize, Deserialize)]
pub(super) struct Adding {
    pub id: String,
    /// What its marketplace says of it.
    pub manifest: Option<String>,
    /// What its page said.
    pub contents: Contents,
    /// What the agent had.
    pub before: Vec<AgentPlugin>,
}

/// How that went.
struct Looked {
    said: Said<()>,
    /// It is as its page said, or off.
    is_settled: bool,
}

impl Core {
    /// Blocking, in the agent's turn. `add`: has the agent fetch it.
    pub(super) fn add_held(
        self: &Arc<Self>,
        hands: &Hands,
        adding: &Adding,
        add: impl FnOnce() -> Said<()>,
    ) -> Said<()> {
        let agent = hands.agent.id();
        let file = self.adding_file(&agent).ok_or_else(|| refusal(GONE))?;
        let written = serde_json::to_vec(adding).map_err(std::io::Error::from);
        let written = written.and_then(|text| loft_config::replace_private(&file, &text));
        written
            .map_err(|_| refusal("Aere couldn’t write in its own folder, so nothing changed."))?;
        loft_config::settle(&file);
        // (Also when it says that it failed, or takes too long: it may be
        // there all the same.)
        let looked = self.look_at_added(hands, adding, add());
        // (The person is told, however that went.)
        gone(&file);
        looked.said
    }

    /// In a file of each agent's: they are changed side by side.
    fn adding_file(&self, agent: &HarnessId) -> Option<PathBuf> {
        let private = self.opts().paths.as_ref()?.private_dir();
        Some(private.join(format!("adding-{agent}.json")))
    }

    /// Looks at one that was being added when the engine ended. Blocking, in
    /// the agent's turn.
    pub(super) fn look_at_left(self: &Arc<Self>, hands: &Hands) -> Said<()> {
        let agent = hands.agent.id();
        let Some(file) = self.adding_file(&agent) else {
            return Ok(());
        };
        let text = match std::fs::read(&file) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err.into()),
        };
        let Ok(adding) = serde_json::from_slice::<Adding>(&text) else {
            tracing::warn!(%agent, "what was being added can't be read");
            gone(&file);
            return Ok(());
        };
        let looked = self.look_at_added(hands, &adding, no(ENDED));
        if looked.is_settled {
            gone(&file);
            return Ok(());
        }
        looked.said
    }

    /// Whatever was being added when the engine ended.
    pub(crate) fn look_at_all_left(self: &Arc<Self>) {
        for agent in AGENTS.map(|id| HarnessId(id.into())) {
            if self.adding_file(&agent).is_some_and(|file| file.exists()) {
                let core = self.clone();
                tokio::spawn(async move {
                    let turn = core.turn_of(&agent);
                    let _mine = turn.lock().await;
                    core.read_now(&agent, false).await;
                });
            }
        }
    }

    /// `None`: they can't be read.
    fn held(&self) -> Option<(PathBuf, Held)> {
        let file = self.opts().paths.as_ref()?.private_dir();
        let file = file.join("held-plugins.json");
        let held = match std::fs::read(&file) {
            Ok(text) => serde_json::from_slice(&text).map_err(std::io::Error::from),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Held::default()),
            Err(err) => Err(err),
        };
        match held {
            Ok(held) => Some((file, held)),
            Err(err) => {
                tracing::warn!(%err, "which plugins were turned off can't be read");
                None
            }
        }
    }

    fn change_held(&self, change: impl FnOnce(&mut Held)) {
        static ONE: Mutex<()> = Mutex::new(());
        let _alone = lock(&ONE);
        let Some((file, mut held)) = self.held() else {
            return;
        };
        let was = held.clone();
        change(&mut held);
        held.retain(|_, its| !its.is_empty());
        if held == was {
            return;
        }
        let text = serde_json::to_vec(&held).map_err(std::io::Error::from);
        if let Err(err) = text.and_then(|text| loft_config::replace_private(&file, &text)) {
            tracing::warn!(%err, "which plugins were turned off isn't kept");
        }
    }

    pub(super) fn is_held<'a>(&self, agent: &HarnessId, ids: impl Iterator<Item = &'a str>) {
        self.change_held(|held| {
            let its = held.entry(agent.clone()).or_default();
            its.extend(ids.map(str::to_owned));
        });
    }

    pub(super) fn is_held_no_more(&self, agent: &HarnessId, id: &str) {
        self.change_held(|held| {
            if let Some(its) = held.get_mut(agent) {
                its.remove(id);
            }
        });
    }

    pub(super) fn was_held(&self, agent: &HarnessId, id: &str) -> bool {
        self.held().is_none_or(|(_, held)| {
            let its = held.get(agent);
            its.is_some_and(|its| its.contains(id))
        })
    }

    /// Not those that are gone by now, or that the person turned on in a
    /// terminal.
    pub(super) fn holds_only_those_off(&self, agent: &HarnessId, now: &[AgentPlugin]) {
        self.change_held(|held| {
            if let Some(its) = held.get_mut(agent) {
                its.retain(|id| now.iter().any(|one| one.id == *id && !one.is_on));
            }
        });
    }

    /// `done`: what the agent said of it.
    fn look_at_added(self: &Arc<Self>, hands: &Hands, adding: &Adding, done: Said<()>) -> Looked {
        let settled = |said| Looked {
            said,
            is_settled: true,
        };
        let (agent, before) = (hands.agent.id(), &adding.before);
        let now = hands.plugins.setup(&[]).map(|setup| setup.plugins);
        // (It can't say what it has: that isn't "as before".)
        let is_read = now.is_ok();
        let now = now.unwrap_or_default();
        let found = now.iter().find(|plugin| plugin.id == adding.id);
        let had = before.iter().find(|plugin| plugin.id == adding.id);
        let is_as_before = match (found, had) {
            (Some(now), Some(had)) => {
                (&now.version, &now.folder, now.is_on) == (&had.version, &had.folder, had.is_on)
            }
            (None, _) => true,
            (Some(_), None) => false,
        };
        if done.is_err() && is_read && is_as_before {
            return settled(done);
        }
        let plugin = found.cloned().unwrap_or_else(|| AgentPlugin {
            id: adding.id.clone(),
            slug: adding.id.split('@').next().unwrap_or_default().to_owned(),
            is_on: true,
            ..AgentPlugin::default()
        });
        // Others that are on by now came with it.
        let were_on = |id: &str| {
            let mut had = before.iter();
            had.any(|had| had.id == id && had.is_on)
        };
        let came = now
            .iter()
            .filter(|one| one.is_on && one.id != adding.id && !were_on(&one.id));
        let came: Vec<_> = came.collect();
        let why = match self.own_copy(&plugin, &agent, adding.manifest.clone()) {
            Ok(_) if !came.is_empty() => "it brings other plugins",
            Ok(has) if !has.contents.does_more_than(&adding.contents) => {
                if done.is_ok() {
                    self.is_held_no_more(&agent, &adding.id);
                }
                return settled(done);
            }
            Ok(_) => "it does more by itself than its page said",
            Err(_) => "Aere can’t see what is in it",
        };
        let name = match plugin.title.is_empty() {
            true => catalog::title(name_of(&plugin)),
            false => plugin.title.clone(),
        };
        self.is_held(&agent, came.iter().map(|one| &*one.id).chain([&*plugin.id]));
        // (It goes first: what it needs can't be turned off while it is on.)
        let is_on = plugin.is_on && hands.plugins.turn(Thing::Plugin(&plugin), false).is_err();
        // (Some need each other: again, as long as one more goes off.)
        let mut still_on = came.clone();
        loop {
            let count = still_on.len();
            still_on.retain(|one| hands.plugins.turn(Thing::Plugin(one), false).is_err());
            if still_on.is_empty() || still_on.len() == count {
                break;
            }
        }
        let still_on: Vec<_> = still_on.into_iter().map(name_of).collect();
        let is_settled = !is_on && still_on.is_empty();
        let others = match (came.is_empty(), still_on.is_empty()) {
            (true, _) => String::new(),
            (_, true) => ", which are off too".into(),
            (_, false) => format!(", and {} couldn’t be turned off", still_on.join(", ")),
        };
        let said = no(match (is_on, done) {
            // (Whether it is there at all is anybody's guess.)
            (true, Err(Refusal(said))) if !is_read => {
                format!("{said} {name} may be there and on all the same, and {why}.")
            }
            (true, _) => format!("{name} couldn’t be turned off, and {why}{others}."),
            (false, _) => {
                format!("{name} is off: {why}{others}. Look at its page before you turn it on.")
            }
        });
        Looked { said, is_settled }
    }
}

fn refusal(why: &str) -> Refusal {
    Refusal(why.into())
}

fn gone(file: &Path) {
    if let Err(err) = std::fs::remove_file(file)
        && err.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(%err, "what was being added stays written down");
    }
}
