// Changed for Aere Agents: new here.
//! The page of one plugin: what is in it, from its files, for each agent
//! that can have it. Agents may take it from different places.
//!
//! An agent that has the newest one is shown its own copy; any other what
//! its marketplace has. Only that can be added, and an agent that fetches
//! it itself is held to it: one that does more by itself than its page said
//! is turned off again.

use super::changes::NO_MARKET;
use super::*;
use aere_kit::{Contents, Files, Source};
use aere_market::Archives;
use loft_protocol::{
    AgentInside, AgentPlugin, AgentPluginAt, AgentPluginHas, AgentPluginPage, AgentUse,
    PluginsFound,
};

/// How many they look at, at the same time: a window each.
const MOST_PAGES: usize = 4;
/// How many cards are answered at most.
const MOST_CARDS: u32 = 3_000;

pub(super) struct Page {
    at: AgentPluginAt,
    /// Its card, or one made of what its agent says of it.
    card: Listing,
    opened: u64,
    is_over: Arc<AtomicBool>,
    inside: HashMap<HarnessId, Inside>,
}

/// The files of one agent's.
struct Inside {
    offer: Offer,
    /// They are the ones the agent has already.
    is_own: bool,
    version: Option<String>,
    /// The agent may have others by now.
    is_old: bool,
    state: State,
    /// Which look at them this is.
    seen: u64,
}

#[derive(Clone)]
enum State {
    Loading,
    Ready(Arc<Got>),
    Failed(String),
}

struct Got {
    files: Files,
    contents: Contents,
}

/// What the person was shown, and wants.
pub(super) struct Shown {
    /// The card's.
    pub card: String,
    /// The plugin that it is a newer version of.
    pub has: Option<String>,
    id: String,
    got: Arc<Got>,
    manifest: Option<String>,
}

/// The files an agent has already, as if a marketplace offered them.
/// `manifest`: what the marketplace says of them.
fn own_offer(folder: &str, agent: &HarnessId, manifest: Option<String>) -> Offer {
    Offer {
        market: match agent.as_str() {
            HarnessId::ANTIGRAVITY => Market(Market::ANTIGRAVITY.into()),
            agent => Market::own(agent, ""),
        },
        source: Source {
            path: folder.to_owned(),
            ..Source::default()
        },
        version: None,
        manifest,
        slug: None,
    }
}

fn made_of(plugin: &AgentPlugin) -> Listing {
    Listing {
        id: plugin.id.clone(),
        name: match plugin.title.is_empty() {
            true => catalog::title(&plugin.slug),
            false => plugin.title.clone(),
        },
        description: plugin.summary.clone(),
        maker: None,
        kind: None,
        homepage: None,
        installs: 0,
        logo: None,
        offers: Vec::new(),
        words: Default::default(),
    }
}

/// `card` as the marketplace of `agent` describes it. `None`: that has no such
/// plugin.
fn said_for(card: &Listing, agent: &HarnessId) -> Option<Listing> {
    let market = &offer_for(card, agent)?.market;
    Some(Listing {
        description: card.said_in(market).to_owned(),
        ..card.clone()
    })
}

fn card_at(cards: &[Listing], at: &AgentPluginAt) -> Option<Listing> {
    let (card, agent) = match at {
        AgentPluginAt::Card { id, agent } => {
            (cards.iter().find(|card| card.id == *id)?, agent.as_ref())
        }
        AgentPluginAt::Own { agent, id } => (card_of(cards, id, agent)?.0, Some(agent)),
    };
    let said = agent.and_then(|agent| said_for(card, agent));
    Some(said.unwrap_or_else(|| card.clone()))
}

impl Page {
    /// The plugin as `agent` has it.
    fn plugin_of<'a>(
        &self,
        agent: &HarnessId,
        plugins: &'a [AgentPlugin],
    ) -> Option<&'a AgentPlugin> {
        if let AgentPluginAt::Own { agent: of, id } = &self.at
            && of == agent
            && let Some(own) = plugins.iter().find(|plugin| plugin.id == *id)
        {
            return Some(own);
        }
        let ids = self
            .card
            .offers
            .iter()
            .filter_map(|offer| id_of(offer, agent));
        let ids: BTreeSet<String> = ids.collect();
        plugins.iter().find(|plugin| ids.contains(&plugin.id))
    }
}

type Fetch = (String, Arc<AtomicBool>, Offer, Vec<(HarnessId, u64)>);

impl Core {
    // -- the marketplace ----------------------------------------------------

    pub(crate) async fn find_agent_plugins(
        self: &Arc<Self>,
        agent: HarnessId,
        (typed, most): (String, u32),
        opens: bool,
    ) -> CoreResult<Response> {
        self.check_used(&agent).map_err(|why| refused(why.0))?;
        self.env_async().await;
        let Some(shop) = self.shop() else {
            let found = PluginsFound {
                is_empty: true,
                ..Default::default()
            };
            return Ok(Response::PluginsFound { found });
        };
        let markets = shop.markets.clone();
        let has = self.seen_of(&agent).setup.plugins;
        let find = move || {
            // (Before the cards: what comes in between is said again.)
            match opens {
                true => markets.open(),
                false => markets.load(),
            }
            let is_loading = markets.is_loading();
            let cards = markets.cards();
            let its = cards.iter().filter_map(|card| said_for(card, &agent));
            let its: Vec<Listing> = its.collect();
            let found = catalog::found(&its, &typed, None, None);
            let ids: BTreeSet<&str> = has.iter().map(|plugin| &*plugin.id).collect();
            let shown = found
                .iter()
                .take(most.min(MOST_CARDS) as usize)
                .map(|card| {
                    let mut its = card.offers.iter().filter_map(|offer| id_of(offer, &agent));
                    crate::project_market::card_of(card, its.any(|id| ids.contains(&*id)))
                });
            PluginsFound {
                cards: shown.collect(),
                count: (found.len() as u32).min(MOST_CARDS),
                is_loading,
                is_empty: cards.is_empty(),
                ..Default::default()
            }
        };
        let found = tokio::task::spawn_blocking(find).await;
        Ok(Response::PluginsFound {
            found: found.map_err(crate::internal)?,
        })
    }

    pub(crate) async fn agent_plugin_icon(self: &Arc<Self>, logo: String) -> CoreResult<Response> {
        self.picture(logo, |_| false).await
    }

    // -- opening one --------------------------------------------------------

    pub(crate) async fn open_agent_plugin(
        self: &Arc<Self>,
        look: String,
        at: AgentPluginAt,
    ) -> CoreResult<Response> {
        let gone = || {
            ErrorBody::new(
                ErrorCode::NotFound,
                "It isn’t in the marketplaces any more.",
            )
        };
        let cards = self.shop.get().map(|shop| shop.markets.cards());
        let cards = cards.as_ref().map_or(&[][..], |cards| &cards[..]);
        let card = match &at {
            AgentPluginAt::Card { .. } => card_at(cards, &at),
            AgentPluginAt::Own { agent, id } => {
                let seen = self.seen_of(agent);
                card_at(cards, &at).or_else(|| seen.plugin(id).ok().map(made_of))
            }
        };
        let page = Page {
            card: card.ok_or_else(gone)?,
            at,
            opened: self.board.number(),
            is_over: Arc::default(),
            inside: HashMap::new(),
        };
        {
            let mut pages = lock(&self.board.pages);
            if pages.len() >= MOST_PAGES && !pages.contains_key(&look) {
                let oldest = pages.iter().min_by_key(|(_, page)| page.opened);
                let oldest = oldest.map(|(look, _)| look.clone());
                close(&mut pages, &oldest.unwrap_or_default());
            }
            close(&mut pages, &look);
            pages.insert(look.clone(), page);
        }
        // (Any of them may have it.)
        for agent in AGENTS.map(|id| HarnessId(id.into())) {
            let is_new = self.see(&agent, |seen| seen.phase == AgentPhase::Idle);
            if is_new && self.is_used(&agent) {
                self.read_soon(&agent, true, true);
            }
        }
        if let Some(shop) = self.shop() {
            shop.markets.load();
        }
        self.tend_pages();
        self.agent_plugin_page(look).await
    }

    pub(crate) fn close_agent_plugin(&self, look: &str) -> Response {
        close(&mut lock(&self.board.pages), look);
        // (An archive may have come with it.)
        if let Some(shop) = self.shop.get() {
            shop.archives.tidy(false);
        }
        Response::Ok
    }

    /// Looks at what each page is to show by now: an agent got the plugin,
    /// another version of it, or lost it, or the marketplaces were read.
    pub(crate) fn tend_pages(self: &Arc<Self>) {
        if lock(&self.board.pages).is_empty() {
            return;
        }
        let agents = AGENTS.map(|id| HarnessId(id.into()));
        let agents = agents.into_iter().filter(|agent| self.is_used(agent));
        let agents: Vec<_> = agents
            .map(|agent| {
                let seen = self.seen_of(&agent);
                (agent, seen.phase, seen.setup.plugins)
            })
            .collect();
        // Those that are being read may have it: their own files are looked
        // at then, so everything waits for them.
        let is_unread =
            |phase: &AgentPhase| matches!(phase, AgentPhase::Idle | AgentPhase::Loading);
        if agents.iter().any(|(_, phase, _)| is_unread(phase)) {
            return;
        }
        let cards = self.shop.get().map(|shop| shop.markets.cards());
        let cards = cards.as_ref().map_or(&[][..], |cards| &cards[..]);
        let mut fetches: Vec<Fetch> = Vec::new();
        for (look, page) in lock(&self.board.pages).iter_mut() {
            if let Some(card) = card_at(cards, &page.at) {
                page.card = card;
            }
            for (agent, phase, plugins) in &agents {
                let plugin = page.plugin_of(agent, plugins);
                let offered = offer_for(&page.card, agent);
                let is_newer =
                    |plugin: &&AgentPlugin| offered.is_some_and(|of| newer(plugin, of).is_some());
                let own = plugin.filter(|plugin| !is_newer(plugin));
                let folder = own.and_then(|own| own.folder.as_deref());
                let manifest = || offered.and_then(|offer| offer.manifest.clone());
                let own_offer = folder.map(|folder| own_offer(folder, agent, manifest()));
                let is_own = own_offer.is_some();
                let version = plugin.and_then(|plugin| plugin.version.clone());
                let wanted = own_offer.or_else(|| offered.cloned());
                let wanted = wanted.filter(|_| *phase == AgentPhase::Ready);
                let Some(offer) = wanted else {
                    page.inside.remove(agent);
                    continue;
                };
                let before = page.inside.remove(agent);
                let is_same = |before: &Inside| {
                    before.offer == offer && before.version == version && !before.is_old
                };
                if let Some(before) = before.as_ref().filter(|before| is_same(before)) {
                    let state = before.state.clone();
                    let (seen, is_old) = (before.seen, false);
                    let inside = Inside {
                        offer,
                        is_own,
                        version,
                        is_old,
                        state,
                        seen,
                    };
                    page.inside.insert(agent.clone(), inside);
                    continue;
                }
                // The old words stay until its own copy is read. What is
                // there to be added is only what was looked at.
                let state = before.map(|before| before.state);
                let state = state.filter(|state| is_own && matches!(state, State::Ready(_)));
                let seen = self.board.number();
                match fetches
                    .iter_mut()
                    .find(|(of, _, one, _)| of == look && *one == offer)
                {
                    Some((.., whose)) => whose.push((agent.clone(), seen)),
                    None => {
                        let whose = vec![(agent.clone(), seen)];
                        fetches.push((look.clone(), page.is_over.clone(), offer.clone(), whose));
                    }
                }
                let inside = Inside {
                    offer,
                    is_own,
                    version,
                    is_old: false,
                    state: state.unwrap_or(State::Loading),
                    seen,
                };
                page.inside.insert(agent.clone(), inside);
            }
        }
        for fetch in fetches {
            let core = self.clone();
            in_the_background(move || core.fetch(fetch));
        }
    }

    /// Blocking.
    fn fetch(self: &Arc<Self>, (look, is_over, offer, whose): Fetch) {
        let is_stopped = || is_over.load(Ordering::Relaxed);
        let state = match self.whole(&offer, &is_stopped) {
            Ok(Look {
                files, contents, ..
            }) => State::Ready(Arc::new(Got { files, contents })),
            Err(Refusal(why)) => State::Failed(why),
        };
        let mut told = None;
        if let Some(page) = lock(&self.board.pages).get_mut(&look) {
            for (agent, seen) in whose {
                let inside = page.inside.get_mut(&agent);
                if let Some(inside) = inside.filter(|inside| inside.seen == seen) {
                    inside.state = state.clone();
                    told = Some(agent);
                }
            }
        }
        if let Some(agent) = told {
            self.tell_of(&agent);
        }
    }

    /// All that an agent would run is in it, what only that one can use too.
    fn whole(self: &Arc<Self>, offer: &Offer, is_stopped: &dyn Fn() -> bool) -> Said<Look> {
        // (What Claude Code adds to it is what its own copy of the
        // marketplace says by now.)
        let is_own = offer.source.repo.is_none() && offer.market.agent() == Some(HarnessId::CLAUDE);
        let said = match is_own {
            true => catalog::claude_entry(Path::new(&offer.source.path))?,
            false => None,
        };
        let offer = &match said {
            Some(manifest) => Offer {
                manifest,
                ..offer.clone()
            },
            None => offer.clone(),
        };
        match self.shop() {
            Some(shop) => Look::whole(offer, &*shop.web, &shop.archives, is_stopped),
            // (What is on this computer needs none.)
            None if offer.source.repo.is_none() && offer.source.archive.is_none() => {
                let archives = Archives::new(PathBuf::new());
                Look::whole(offer, &Nowhere, &archives, is_stopped)
            }
            None => no(NO_MARKET),
        }
    }

    /// What an agent has of `plugin`. (`None`: it can't be told.)
    pub(super) fn own_copy(
        self: &Arc<Self>,
        plugin: &AgentPlugin,
        agent: &HarnessId,
        manifest: Option<String>,
    ) -> Said<Look> {
        let folder = plugin
            .folder
            .as_ref()
            .filter(|_| !plugin.is_marketplace_folder);
        let folder = folder.ok_or_else(|| Refusal(GONE.into()))?;
        self.whole(&own_offer(folder, agent, manifest), &|| false)
    }

    // -- showing it ---------------------------------------------------------

    pub(crate) async fn agent_plugin_page(self: &Arc<Self>, look: String) -> CoreResult<Response> {
        // (One that was turned on since it was opened: the page waits for it.)
        for agent in AGENTS.map(|id| HarnessId(id.into())) {
            let is_open = lock(&self.board.pages).contains_key(&look);
            if is_open && self.is_used(&agent) && self.seen_of(&agent).phase == AgentPhase::Idle {
                self.read_soon(&agent, false, false);
            }
        }
        let core = self.clone();
        let page = tokio::task::spawn_blocking(move || core.page(&look)).await;
        let gone = || ErrorBody::new(ErrorCode::NotFound, "It was closed.");
        let page = page.map_err(crate::internal)?.ok_or_else(gone)?;
        Ok(Response::AgentPluginPage {
            page: Box::new(page),
        })
    }

    fn page(self: &Arc<Self>, look: &str) -> Option<AgentPluginPage> {
        let agents = AGENTS.map(|id| self.all_of_agent(&HarnessId(id.into())));
        let pages = lock(&self.board.pages);
        let page = pages.get(look)?;
        let card = &page.card;
        let mut shown = AgentPluginPage {
            name: card.name.clone(),
            description: card.description.clone(),
            logo: card.logo.clone(),
            ..AgentPluginPage::default()
        };
        let maker = card.maker.as_ref().map(|maker| format!("By {maker}"));
        let first = card.offers.first();
        let from = first.map(|offer| card.from(&offer.market));
        let from: Vec<String> = maker.into_iter().chain(from).collect();
        shown.from = from.join(" · ");
        let own = first.and_then(|offer| offer.source.page());
        shown.page = card.homepage.clone().or(own);
        let mut found: Vec<(Arc<Got>, Vec<HarnessId>)> = Vec::new();
        for has in agents {
            if matches!(has.phase, AgentPhase::Missing | AgentPhase::Off) {
                continue;
            }
            let plugin = page.plugin_of(&has.agent, &has.plugins);
            let inside = page.inside.get(&has.agent);
            let mut is_busy = has.busy.iter().map(|busy| match (busy, plugin) {
                (AgentBusy::Updating { item } | AgentBusy::Removing { item }, Some(plugin)) => {
                    matches!(item, AgentItem::Plugin { id } if *id == plugin.id)
                }
                (AgentBusy::Adding { id }, _) => *id == card.id,
                _ => false,
            });
            if let Some(State::Ready(got)) = inside.map(|inside| &inside.state) {
                match found
                    .iter_mut()
                    .find(|(one, _)| one.contents == got.contents)
                {
                    Some((_, agents)) => agents.push(has.agent.clone()),
                    None => found.push((got.clone(), vec![has.agent.clone()])),
                }
            }
            shown.uses.push(AgentUse {
                plugin: plugin.map(|plugin| plugin.id.clone()),
                is_on: plugin.is_some_and(|plugin| plugin.is_on),
                has_update: plugin.is_some_and(|plugin| plugin.update.is_some()),
                is_offered: offer_for(card, &has.agent).is_some(),
                is_busy: is_busy.any(|is| is),
                inside: inside.map(|inside| match &inside.state {
                    State::Loading => AgentInside::Loading,
                    // (It was just added, or not: it is being read.)
                    State::Ready(_) if inside.is_old || inside.is_own && plugin.is_none() => {
                        AgentInside::Loading
                    }
                    State::Ready(_) => AgentInside::Ready,
                    State::Failed(why) => AgentInside::Failed { why: why.clone() },
                }),
                seen: inside.map_or(0, |inside| inside.seen),
                agent: has.agent,
                phase: has.phase,
            });
        }
        drop(pages);
        let inside = found.into_iter().map(|(got, agents)| {
            let contents = &got.contents;
            let needs = words::asked(contents).into_iter().map(|ask| ask.title);
            AgentPluginHas {
                agents,
                brings: words::brings(contents),
                places: words::places(contents),
                others: words::others(contents),
                apps: words::apps(contents),
                needs: needs.collect(),
                times: words::times(contents),
                runs: words::runs(contents),
            }
        });
        shown.inside = inside.collect();
        Some(shown)
    }

    // -- adding it ----------------------------------------------------------

    /// What `agent` would get, if it is still what the person was shown.
    pub(super) fn shown_in(&self, look: &str, agent: &HarnessId, seen: u64) -> Said<Shown> {
        let plugins = self.seen_of(agent).setup.plugins;
        let pages = lock(&self.board.pages);
        let changed = || Refusal("Aere doesn’t have its files any more. Open it again.".into());
        let page = pages.get(look).ok_or_else(changed)?;
        let inside = page.inside.get(agent);
        let inside =
            inside.filter(|inside| inside.seen == seen && !inside.is_own && !inside.is_old);
        let inside = inside.ok_or_else(changed)?;
        let State::Ready(got) = &inside.state else {
            return Err(changed());
        };
        let has = page
            .plugin_of(agent, &plugins)
            .map(|plugin| plugin.id.clone());
        let id = has.clone().or_else(|| id_of(&inside.offer, agent));
        Ok(Shown {
            card: page.card.id.clone(),
            has,
            id: id.ok_or_else(changed)?,
            got: got.clone(),
            manifest: inside.offer.manifest.clone(),
        })
    }

    /// Blocking.
    pub(super) fn add_shown(self: &Arc<Self>, hands: &Hands, shown: &Shown) -> Said<()> {
        let agent = hands.agent.id();
        // (As it is now: its switch may have been moved since, and an update
        // leaves it where it is.)
        let had = match &shown.has {
            Some(id) => Some(hands.seen.plugin(id)?),
            None => None,
        };
        let add = |folder: Option<PathBuf>| {
            let pick = Pick {
                id: shown.id.clone(),
                folder,
            };
            let done = match had {
                Some(plugin) => hands.plugins.update(plugin, &pick),
                None => hands.plugins.install(&pick),
            };
            done.map_err(said)
        };
        if shown.got.contents.has_others() {
            return no(format!(
                "It adds other plugins with it, which Aere can’t show you. Use {} itself for it.",
                hands.name()
            ));
        }
        let done = if agent.as_str() == HarnessId::ANTIGRAVITY {
            // It is given the very files, which no agent can reach meanwhile.
            let private = self.opts().paths.as_ref().map(|paths| paths.private_dir());
            let private = private.ok_or_else(|| Refusal(GONE.into()))?;
            let making = tempfile::Builder::new()
                .prefix("plugin-")
                .tempdir_in(private);
            let making = making.map_err(Refusal::from)?;
            // (It may name the plugin after its folder.)
            let folder = making.path().join(plain(&shown.id));
            shown.got.files.write_to(&folder)?;
            add(Some(folder))
        } else {
            // (Also when it says that it failed, or takes too long: it may be
            // there all the same. And the person may have turned another one
            // on in a terminal since Aere last looked.)
            let before = hands.plugins.setup(&[]).map_err(said)?.plugins;
            let done = add(None);
            self.check_added(hands, shown, &before, done)
        };
        for page in lock(&self.board.pages).values_mut() {
            if let Some(inside) = page.inside.get_mut(&agent) {
                inside.is_old = true;
            }
        }
        done
    }

    /// Claude Code and Codex fetch a plugin themselves, a moment after the
    /// person was shown what is in it. One that does more by itself than
    /// that is turned off again, and so is one that can't be looked at, or
    /// isn't where the agent runs it.
    /// `before`: what the agent had. `done`: what it said of it.
    fn check_added(
        self: &Arc<Self>,
        hands: &Hands,
        shown: &Shown,
        before: &[AgentPlugin],
        done: Said<()>,
    ) -> Said<()> {
        let agent = hands.agent.id();
        let now = hands.plugins.setup(&[]).map(|setup| setup.plugins);
        // (It can't say what it has: that isn't "as before".)
        let is_read = now.is_ok();
        let now = now.unwrap_or_default();
        let found = now.iter().find(|plugin| plugin.id == shown.id);
        let had = before.iter().find(|plugin| plugin.id == shown.id);
        let is_as_before = match (found, had) {
            (Some(now), Some(had)) => {
                (&now.version, &now.folder, now.is_on) == (&had.version, &had.folder, had.is_on)
            }
            (None, _) => true,
            (Some(_), None) => false,
        };
        if done.is_err() && is_read && is_as_before {
            return done;
        }
        let plugin = found.cloned().unwrap_or_else(|| AgentPlugin {
            id: shown.id.clone(),
            slug: shown.id.split('@').next().unwrap_or_default().to_owned(),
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
            .filter(|one| one.is_on && one.id != shown.id && !were_on(&one.id));
        let came: Vec<_> = came.collect();
        let why = match self.own_copy(&plugin, &agent, shown.manifest.clone()) {
            Ok(_) if !came.is_empty() => "it brings other plugins",
            Ok(has) if !has.contents.does_more_than(&shown.got.contents) => return done,
            Ok(_) => "it does more by itself than its page said",
            Err(_) => "Aere can’t see what is in it",
        };
        let name = match plugin.title.is_empty() {
            true => catalog::title(name_of(&plugin)),
            false => plugin.title.clone(),
        };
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
        let others = match (came.is_empty(), still_on.is_empty()) {
            (true, _) => String::new(),
            (_, true) => ", which are off too".into(),
            (_, false) => format!(", and {} couldn’t be turned off", still_on.join(", ")),
        };
        if is_on && !is_read && done.is_err() {
            return done;
        }
        no(match is_on {
            true => format!("{name} couldn’t be turned off, and {why}{others}."),
            false => {
                format!("{name} is off: {why}{others}. Look at its page before you turn it on.")
            }
        })
    }
}

fn close(pages: &mut HashMap<String, Page>, look: &str) {
    if let Some(page) = pages.remove(look) {
        page.is_over.store(true, Ordering::Relaxed);
    }
}

/// `id` as the name of a folder.
fn plain(id: &str) -> String {
    let plain = id.chars().map(|c| match c {
        c if c.is_ascii_alphanumeric() || c == '-' || c == '_' => c,
        _ => '-',
    });
    let plain: String = plain.take(64).collect();
    if plain.is_empty() {
        "plugin".into()
    } else {
        plain
    }
}

/// No way to the web.
struct Nowhere;

impl aere_market::Web for Nowhere {
    fn get(
        &self,
        _: &str,
        _: u64,
        _: &mut dyn std::io::Write,
        _: &dyn Fn() -> bool,
    ) -> Result<(), aere_market::Failure> {
        Err(aere_market::Failure::Unreachable)
    }
}
