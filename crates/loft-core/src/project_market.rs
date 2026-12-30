// Changed for Aere Agents: new here.
//! The marketplace: the agents' own lists of plugins as one, read, fetched
//! and explained by `aere-market`, and the plugins that the person added to
//! a project, kept by `aere-kit`.
//!
//! A plugin's MCP servers are the project's tools, for every agent. Claude
//! Code gets the rest whole, the others the skills in it.
//!
//! Nothing is asked for before the person opens the marketplace, and nothing
//! in a plugin runs before they saw what would, and added it.

use crate::project_servers::aside;
use crate::{Core, CoreResult, ErrorBody, ErrorCode, internal, lock};
use aere_kit::{Contents, Fetched, Files, Keys, Kit, Market, Offer, Plugin, Source};
use aere_market::{
    Archives, KEPT_FOR, Kind, Listing, Look, Markets, Own, Pictures, Web, catalog, words,
};
use loft_protocol::{
    Event, HarnessId, Marketplace, PluginAsk, PluginAt, PluginCard, PluginKind, PluginLook,
    PluginSearch, PluginsFound, ProjectId, ProjectPlugin, Response, ToolKey,
};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

/// How many cards are answered at most.
const MOST_CARDS: u32 = 600;
/// How long what was fetched waits for the person, who may first have to
/// make a key at its service.
const WAITS: Duration = Duration::from_secs(3600);
/// How many they look at, at the same time: a window each.
const MOST_LOOKS: usize = 4;
/// Pictures that are fetched at a time.
const PICTURES_AT_ONCE: usize = 8;

/// Where it all comes from.
pub(crate) struct Shop {
    pub(crate) markets: Arc<Markets>,
    pub(crate) archives: Arc<Archives>,
    pictures: Arc<Pictures>,
    fetching: tokio::sync::Semaphore,
    pub(crate) web: Arc<dyn Web>,
    /// What the person looks at, by the app's number for it.
    looks: Mutex<HashMap<String, Looking>>,
    is_tidying: AtomicBool,
}

struct Looking {
    project: ProjectId,
    since: Instant,
    is_stopped: Arc<AtomicBool>,
    /// `None`: it is on its way.
    fetched: Option<Arc<Ready>>,
}

/// A plugin that can be added.
struct Ready {
    new: Fetched,
    files: Files,
    /// Every place its card says it is at.
    sources: Vec<Source>,
}

/// The agents' programs on this computer.
struct Agents(Weak<Core>);

impl Agents {
    fn ask(&self, harness: &str) -> Result<Option<Value>, String> {
        let core = self.0.upgrade().ok_or("Aere is closing.")?;
        let id = HarnessId(harness.to_owned());
        let config = crate::harness_config(&core.config(), &id);
        let Some(harness) = core.harness(&id).filter(|_| config.enabled) else {
            return Ok(None);
        };
        let env = core.env_with_keys(&id, &core.env(), &config);
        let binary = (config.path != "auto").then(|| std::path::PathBuf::from(&config.path));
        let said = harness.marketplaces(&env, binary);
        said.map_err(|err| format!("{err:#}"))
    }
}

impl Own for Agents {
    fn claude(&self) -> Result<Option<Value>, String> {
        self.ask(HarnessId::CLAUDE)
    }

    fn codex(&self) -> Result<Option<Value>, String> {
        self.ask(HarnessId::CODEX)
    }
}

impl Shop {
    pub(crate) fn of(paths: &loft_config::Paths, web: Arc<dyn Web>, core: &Weak<Core>) -> Self {
        let private = paths.private_dir();
        let archives = Arc::new(Archives::new(private.clone()));
        let hears = {
            let core = core.clone();
            move || {
                if let Some(core) = core.upgrade() {
                    core.tend_pages();
                }
                if let Some(core) = core.upgrade()
                    && let Err(err) = core.commit(vec![Event::MarketplacesChanged])
                {
                    tracing::warn!(?err, "say that a marketplace was read");
                }
            }
        };
        let markets = Markets::new(
            private.join("marketplaces.json"),
            web.clone(),
            Arc::new(Agents(core.clone())),
            archives.clone(),
            hears,
        );
        Self {
            markets: Arc::new(markets),
            archives,
            pictures: Arc::new(Pictures::new(private.join("plugin-pictures"))),
            fetching: tokio::sync::Semaphore::new(PICTURES_AT_ONCE),
            web,
            looks: Mutex::default(),
            is_tidying: AtomicBool::default(),
        }
    }

    /// Lets go of what nobody waits for any more. How long the rest has.
    fn tidy(&self) -> Option<Duration> {
        let mut looks = lock(&self.looks);
        looks.retain(|_, look| look.since.elapsed() < WAITS);
        let left = looks.values();
        let left = left.map(|look| WAITS.saturating_sub(look.since.elapsed()));
        let left = left.min();
        drop(looks);
        self.archives.tidy(false).into_iter().chain(left).min()
    }
}

fn refused(why: impl Into<String>) -> ErrorBody {
    ErrorBody::new(ErrorCode::Conflict, why)
}

fn closed() -> ErrorBody {
    refused("There is no marketplace here.")
}

fn agent_of(market: &Market) -> Option<HarnessId> {
    market.agent().map(|name| HarnessId(name.to_owned()))
}

pub(crate) fn card_of(card: &Listing, is_added: bool) -> PluginCard {
    let mut agents = Vec::new();
    for agent in card.offers.iter().filter_map(|of| agent_of(&of.market)) {
        if !agents.contains(&agent) {
            agents.push(agent);
        }
    }
    let first = card.offers.first().filter(|_| agents.is_empty());
    PluginCard {
        id: card.id.clone(),
        name: card.name.clone(),
        description: card.description.clone(),
        logo: card.logo.clone(),
        agents,
        from: first.map(|offer| offer.market.name().to_owned()),
        is_added,
    }
}

/// A card made of what the project knows of a plugin that is in no
/// marketplace any more, or before they are read.
fn made_of(plugin: &Plugin) -> Listing {
    Listing {
        id: plugin.listing.clone(),
        name: plugin.name.clone(),
        description: plugin.description.clone(),
        maker: None,
        kind: None,
        homepage: None,
        installs: 0,
        logo: plugin.logo.clone(),
        offers: vec![Offer {
            market: plugin.market.clone(),
            source: plugin.source.clone(),
            version: plugin.offered.clone(),
            manifest: None,
            slug: None,
        }],
        words: Default::default(),
    }
}

fn look_of(card: &Listing, offer: &Offer, contents: &Contents, has: &[String]) -> PluginLook {
    let maker = card.maker.as_ref();
    let maker = maker.map(|maker| format!("By {maker} · "));
    let asks = words::asked(contents).into_iter().map(|ask| PluginAsk {
        is_told: contents.asks.contains_key(&ask.name),
        has_one: has.contains(&ask.name),
        name: ask.name,
        title: ask.title,
        help: ask.help,
        is_address: ask.is_address,
        is_optional: ask.is_optional,
    });
    let agents = words::agents(contents).into_iter();
    let left_out = contents.unusable.iter();
    PluginLook {
        id: None,
        plugin: None,
        name: card.name.clone(),
        description: card.description.clone(),
        logo: card.logo.clone(),
        from: maker.unwrap_or_default() + &card.from(&offer.market),
        page: card.homepage.clone().or_else(|| offer.source.page()),
        brings: words::brings(contents),
        agents: agents.map(|(agent, has)| (agent.into(), has)).collect(),
        places: words::places(contents),
        left_out: (left_out.map(|(name, why)| (name.clone(), why.clone()))).collect(),
        scripts: words::scripts(contents),
        runs: words::runs(contents),
        asks: asks.collect(),
        no_update: None,
    }
}

/// The ones that were typed.
fn typed(keys: Vec<ToolKey>) -> Keys {
    let keys = keys.into_iter().filter_map(|key| {
        let value = key.value?.expose().trim().to_owned();
        (!value.is_empty()).then_some((key.name, value))
    });
    keys.collect()
}

/// What the person asked to see.
struct Asked {
    card: Listing,
    /// The one that would be added.
    offer: Offer,
    /// The one the project has.
    plugin: Option<Plugin>,
    /// `offer` is another version than that.
    is_update: bool,
}

impl Core {
    /// The way to the marketplaces, once somebody wants to see them.
    pub(crate) fn shop(self: &Arc<Self>) -> Option<&Shop> {
        let paths = self.opts().paths.as_ref()?;
        let web = self.opts().market_web.as_ref()?;
        let open = || Shop::of(paths, web.clone(), &Arc::downgrade(self));
        Some(self.shop.get_or_init(open))
    }

    // -- the marketplaces ---------------------------------------------------

    pub(crate) async fn find_plugins(
        self: &Arc<Self>,
        project: &ProjectId,
        search: PluginSearch,
        opens: bool,
    ) -> CoreResult<Response> {
        let kit = self.kit_of(project)?;
        self.env_async().await;
        let Some(shop) = self.shop() else {
            let found = PluginsFound {
                is_empty: true,
                ..Default::default()
            };
            return Ok(Response::PluginsFound { found });
        };
        let markets = shop.markets.clone();
        let find = move || {
            // (Before the cards: what comes in between is said again.)
            match opens {
                true => markets.open(),
                false => markets.load(),
            }
            let is_loading = markets.is_loading();
            let cards = markets.cards();
            let kind = search.kind.map(|kind| match kind {
                PluginKind::Work => Kind::Work,
                PluginKind::Design => Kind::Design,
                PluginKind::Data => Kind::Data,
                PluginKind::Coding => Kind::Coding,
                PluginKind::Writing => Kind::Writing,
            });
            let market = search.market.map(Market);
            let found = catalog::found(&cards, &search.typed, kind, market.as_ref());
            let plugins = kit.plugins().unwrap_or_default();
            let shown = found.iter().take(search.most.min(MOST_CARDS) as usize);
            let shown = shown.map(|card| {
                let is_added = plugins.iter().any(|plugin| card.is_of(plugin));
                card_of(card, is_added)
            });
            let names = |markets: Vec<Market>| {
                let names = markets.iter().map(|market| market.name().to_owned());
                names.collect::<Vec<_>>()
            };
            let there = catalog::markets(&cards).into_iter();
            PluginsFound {
                cards: shown.collect(),
                // (There are no more to ask for.)
                count: (found.len() as u32).min(MOST_CARDS),
                markets: (there.map(|market| Marketplace {
                    name: market.name().to_owned(),
                    id: market.0,
                }))
                .collect(),
                added: markets.added(),
                is_loading,
                is_empty: cards.is_empty(),
                failed: names(markets.failed()),
            }
        };
        let found = tokio::task::spawn_blocking(find).await;
        Ok(Response::PluginsFound {
            found: found.map_err(internal)?,
        })
    }

    /// `work` on the list of marketplaces. Blocking work, for a while.
    async fn with_markets<T: Send + 'static>(
        self: &Arc<Self>,
        work: impl FnOnce(&Markets) -> Result<T, aere_kit::Refusal> + Send + 'static,
    ) -> CoreResult<T> {
        let markets = self.shop().ok_or_else(closed)?.markets.clone();
        let done = aside(move || work(&markets)).await?;
        done.map_err(|why| refused(why.0))
    }

    pub(crate) async fn add_marketplace(self: &Arc<Self>, repo: String) -> CoreResult<Response> {
        let repo = self.with_markets(move |markets| markets.add(&repo)).await?;
        Ok(Response::MarketplaceAdded { repo })
    }

    pub(crate) async fn remove_marketplace(self: &Arc<Self>, repo: String) -> CoreResult<Response> {
        let remove = move |markets: &Markets| markets.remove(&repo);
        self.with_markets(remove).await?;
        Ok(Response::Ok)
    }

    pub(crate) async fn restore_marketplace(
        self: &Arc<Self>,
        repo: String,
    ) -> CoreResult<Response> {
        let put_back = move |markets: &Markets| markets.put_back(&repo);
        self.with_markets(put_back).await?;
        Ok(Response::Ok)
    }

    /// Only a picture that a card or a plugin of the project names: no
    /// address and no file that somebody else thought of.
    pub(crate) async fn plugin_icon(
        self: &Arc<Self>,
        project: &ProjectId,
        logo: String,
    ) -> CoreResult<Response> {
        let kit = self.kit_of(project)?;
        let has = move |logo: &str| {
            let plugins = kit.plugins().unwrap_or_default();
            plugins
                .iter()
                .any(|plugin| plugin.logo.as_deref() == Some(logo))
        };
        self.picture(logo, has).await
    }

    /// The picture at `logo`, if a card names it, or `has` says that it is
    /// known here.
    pub(crate) async fn picture(
        self: &Arc<Self>,
        logo: String,
        has: impl Fn(&str) -> bool + Send + 'static,
    ) -> CoreResult<Response> {
        let none = Response::PluginIcon { data: None };
        let Some(shop) = self.shop() else {
            return Ok(none);
        };
        let _one = shop.fetching.acquire().await.map_err(internal)?;
        let (markets, pictures) = (shop.markets.clone(), shop.pictures.clone());
        let web = shop.web.clone();
        let get = move || {
            let is_it = |card: &Listing| card.logo.as_ref() == Some(&logo);
            let is_known = markets.cards().iter().any(is_it) || has(&logo);
            is_known.then(|| pictures.get(&logo, &*web)).flatten()
        };
        let data = aside(get).await?;
        Ok(Response::PluginIcon {
            data: data.map(Into::into),
        })
    }

    // -- one plugin ---------------------------------------------------------

    /// What the person asked to see, as far as it is known here.
    fn asked_for(markets: &Markets, kit: &Kit, at: PluginAt) -> Result<Asked, aere_kit::Refusal> {
        let plugins = kit.plugins()?;
        let (card, plugin, picked) = match at {
            PluginAt::Card { id, market } => {
                let cards = markets.cards();
                let gone = "It isn’t in the marketplaces any more.";
                let card = cards.iter().find(|card| card.id == id).cloned();
                let card = card.ok_or_else(|| aere_kit::Refusal(gone.into()))?;
                let is_it = |plugin: &&Plugin| card.is_of(plugin);
                let plugin = plugins.iter().find(is_it).cloned();
                (card, plugin, market.map(Market))
            }
            PluginAt::Project { id } => {
                let plugin = kit.plugin(&id)?;
                let card = markets.card_of(&plugin);
                let card = card.unwrap_or_else(|| made_of(&plugin));
                (card, Some(plugin), None)
            }
        };
        let update = plugin.as_ref().and_then(|had| markets.update_for(had));
        let is_update = update.is_some();
        // (The one the project has stays with its marketplace.)
        let picked = plugin.as_ref().map(|had| had.market.clone()).or(picked);
        let is_picked = |offer: &&Offer| Some(&offer.market) == picked.as_ref();
        let from = card.offers.iter().find(is_picked);
        let offer = update.or_else(|| from.or_else(|| card.offers.first()).cloned());
        let nowhere = "Its marketplace doesn’t say where its files are.";
        let offer = offer.ok_or_else(|| aere_kit::Refusal(nowhere.into()))?;
        Ok(Asked {
            card,
            offer,
            plugin,
            is_update,
        })
    }

    pub(crate) async fn look_at_plugin(
        self: &Arc<Self>,
        project: &ProjectId,
        id: String,
        at: PluginAt,
    ) -> CoreResult<Response> {
        let kit = self.kit_of(project)?;
        let shop = self.shop().ok_or_else(closed)?;
        let is_stopped = Arc::new(AtomicBool::default());
        {
            let mut looks = lock(&shop.looks);
            if looks.len() >= MOST_LOOKS && !looks.contains_key(&id) {
                // (One that is there first: it can be fetched again.)
                let age = |look: &Looking| (look.fetched.is_none(), look.since);
                let oldest = looks.iter().min_by_key(|(_, look)| age(look));
                let oldest = oldest.map(|(id, _)| id.clone());
                if let Some(look) = oldest.and_then(|id| looks.remove(&id)) {
                    look.is_stopped.store(true, Ordering::Relaxed);
                }
            }
            let look = Looking {
                project: project.clone(),
                since: Instant::now(),
                is_stopped: is_stopped.clone(),
                fetched: None,
            };
            if let Some(before) = looks.insert(id.clone(), look) {
                before.is_stopped.store(true, Ordering::Relaxed);
            }
        }
        let (markets, archives) = (shop.markets.clone(), shop.archives.clone());
        let (web, stop) = (shop.web.clone(), is_stopped.clone());
        let work = move || -> Result<(PluginLook, Option<Ready>), aere_kit::Refusal> {
            let asked = Self::asked_for(&markets, &kit, at)?;
            let Asked { card, offer, .. } = &asked;
            // What the project has of it.
            let known = |no_update| -> Result<Option<PluginLook>, aere_kit::Refusal> {
                let Some(had) = &asked.plugin else {
                    return Ok(None);
                };
                let has: Vec<String> = kit.plugin_keys(&had.id)?.into_keys().collect();
                Ok(Some(PluginLook {
                    plugin: Some(had.id.clone()),
                    no_update,
                    ..look_of(card, offer, &had.contents, &has)
                }))
            };
            if !asked.is_update
                && let Some(look) = known(None)?
            {
                return Ok((look, None));
            }
            let is_stopped = || stop.load(Ordering::Relaxed);
            let found = match Look::at(offer, &*web, &archives, &is_stopped) {
                Ok(found) => found,
                // The project's own is still there, and its keys can be
                // changed.
                Err(why) => {
                    let look = known(Some(why.0.clone()))?;
                    return look.map(|look| (look, None)).ok_or(why);
                }
            };
            let plugin = asked.plugin.as_ref().map(|had| had.id.clone());
            let has = match &plugin {
                Some(id) => kit.keys_that_stay(id, &found.contents)?,
                None => Vec::new(),
            };
            let look = look_of(card, offer, &found.contents, &has);
            let ready = Ready {
                new: Fetched {
                    listing: card.id.clone(),
                    name: card.name.clone(),
                    description: card.description.clone(),
                    logo: card.logo.clone(),
                    offer: offer.clone(),
                    source: found.source,
                    contents: found.contents,
                },
                files: found.files,
                // (The one that was pressed, should the project have two of these.)
                sources: match &asked.plugin {
                    Some(had) => vec![had.source.clone()],
                    None => card.offers.iter().map(|of| of.source.clone()).collect(),
                },
            };
            Ok((PluginLook { plugin, ..look }, Some(ready)))
        };
        let looked = aside(work).await?;
        let mut looks = lock(&shop.looks);
        let is_it = |look: &&mut Looking| Arc::ptr_eq(&look.is_stopped, &is_stopped);
        let Some(looking) = looks.get_mut(&id).filter(is_it) else {
            drop(looks);
            // (An archive may have come with it.)
            self.tidy_shop();
            return Err(ErrorBody::new(ErrorCode::Stopped, "It was closed."));
        };
        let (mut look, ready) = match looked {
            Ok(looked) => looked,
            Err(why) => {
                looks.remove(&id);
                drop(looks);
                self.tidy_shop();
                return Err(refused(why.0));
            }
        };
        match ready {
            Some(ready) => {
                looking.fetched = Some(Arc::new(ready));
                look.id = Some(id);
            }
            None => drop(looks.remove(&id)),
        }
        drop(looks);
        self.tidy_shop();
        Ok(Response::PluginLook {
            look: Box::new(look),
        })
    }

    pub(crate) fn stop_looking(self: &Arc<Self>, id: &str) -> Response {
        if let Some(shop) = self.shop.get()
            && let Some(look) = lock(&shop.looks).remove(id)
        {
            look.is_stopped.store(true, Ordering::Relaxed);
        }
        Response::Ok
    }

    /// Lets go of what was fetched, in time.
    fn tidy_shop(self: &Arc<Self>) {
        let Some(shop) = self.shop.get() else { return };
        if shop.is_tidying.swap(true, Ordering::Relaxed) {
            return;
        }
        let core = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                let left = {
                    let Some(core) = core.upgrade() else { return };
                    let Some(shop) = core.shop.get() else { return };
                    // (Said first: what comes from here on starts another.)
                    shop.is_tidying.store(false, Ordering::Relaxed);
                    let left = shop.tidy();
                    match left {
                        Some(left) if !shop.is_tidying.swap(true, Ordering::Relaxed) => left,
                        _ => return,
                    }
                };
                // (An archive that comes meanwhile has no longer than this.)
                let left = left.clamp(Duration::from_secs(1), KEPT_FOR);
                tokio::time::sleep(left).await;
            }
        });
    }

    /// Adds what the person looked at, or updates to it.
    pub(crate) async fn add_plugin(
        self: &Arc<Self>,
        project: &ProjectId,
        look: String,
        keys: Vec<ToolKey>,
    ) -> CoreResult<Response> {
        let of = self.project(project)?;
        self.check_not_archived(&of)?;
        // (The app looks again by itself.)
        let gone = || {
            let why = "Aere doesn’t have its files any more. Open it again.";
            ErrorBody::new(ErrorCode::NotFound, why)
        };
        let shop = self.shop().ok_or_else(closed)?;
        let ready = (lock(&shop.looks).get(&look))
            .filter(|look| look.project == *project)
            .and_then(|look| look.fetched.clone())
            .ok_or_else(gone)?;
        let keys = typed(keys);
        let add = move |kit: &Kit| {
            let Ready {
                new,
                files,
                sources,
            } = &*ready;
            let sources: Vec<&Source> = sources.iter().collect();
            let at = Kit::plugin_at(&kit.plugins()?, &new.listing, &sources);
            let had = at.and_then(|at| kit.plugins().ok()?.into_iter().nth(at));
            let kept = match &had {
                Some(had) => kit.keys_that_stay(&had.id, &new.contents)?,
                None => Vec::new(),
            };
            if let Some(why) = words::refuses(&new.contents, &keys, &kept) {
                return Err(aere_kit::Refusal(why));
            }
            let changed = kit.add_plugin(new, files, &sources, &keys)?;
            let now = kit.plugins()?;
            let id = Kit::plugin_at(&now, &new.listing, &sources).map(|at| now[at].id.clone());
            Ok((changed, id.unwrap_or_default()))
        };
        let (changed, plugin_id) = self.with_kit(project, add).await?;
        self.stop_looking(&look);
        for id in &changed.tools {
            self.stop_sign_in(*id);
        }
        self.end_tools(project, changed.tools);
        (changed.sign_ins.iter()).for_each(|kept| self.end_sign_in(kept));
        self.context_changed(&of, true).await?;
        match self.project_context(project).await? {
            Response::ProjectContext { context } => {
                Ok(Response::PluginAdded { plugin_id, context })
            }
            other => Ok(other),
        }
    }

    // -- the ones a project has ---------------------------------------------

    /// Only with what the marketplaces said when they were last read:
    /// nothing is asked for a row.
    pub(crate) fn shown_plugins(&self, plugins: Vec<Plugin>) -> Vec<ProjectPlugin> {
        let markets = self.shop.get().map(|shop| &shop.markets);
        let shown = plugins.into_iter().map(|plugin| {
            let update = markets.and_then(|markets| markets.update_for(&plugin));
            let logo = || markets?.card_of(&plugin)?.logo;
            ProjectPlugin {
                logo: plugin.logo.clone().or_else(logo),
                from: plugin.market.name().to_owned(),
                brings: words::brings(&plugin.contents),
                has_update: update.is_some(),
                id: plugin.id,
                name: plugin.name,
                description: plugin.description,
                is_on: plugin.is_on,
            }
        });
        shown.collect()
    }

    pub(crate) async fn turn_plugin(
        &self,
        project: &ProjectId,
        id: String,
        is_on: bool,
    ) -> CoreResult<()> {
        let turn = move |kit: &Kit| kit.turn_plugin(&id, is_on);
        let tools = self.with_kit(project, turn).await?;
        if !is_on {
            self.end_tools(project, tools);
        }
        Ok(())
    }

    /// Takes it out, with its tools. It can be put back for a while; then
    /// its keys are gone, and its services are told.
    pub(crate) async fn remove_plugin(
        self: &Arc<Self>,
        project: &ProjectId,
        id: String,
    ) -> CoreResult<()> {
        let kit = self.kit_of(project)?;
        let remove = move |kit: &Kit| kit.remove_plugin(&id);
        let Some(out) = self.with_kit(project, remove).await? else {
            return Ok(());
        };
        for id in &out.tools {
            self.stop_sign_in(*id);
        }
        self.end_tools(project, out.tools);
        out.gone.iter().for_each(|kept| self.end_sign_in(kept));
        let project = project.clone();
        self.after_put_back(move |core| {
            (kit.let_plugin_go(out.time).iter()).for_each(|kept| core.end_sign_in(kept));
            core.drop_plugin_data(&project, &kit);
        });
        Ok(())
    }

    /// Agents have them from the next start of its tools on.
    pub(crate) async fn save_plugin_keys(
        &self,
        project: &ProjectId,
        id: String,
        keys: Vec<ToolKey>,
    ) -> CoreResult<()> {
        let keys = typed(keys);
        let save = move |kit: &Kit| {
            let plugin = kit.plugin(&id)?;
            let kept: Vec<String> = kit.plugin_keys(&id)?.into_keys().collect();
            if let Some(why) = words::refuses(&plugin.contents, &keys, &kept) {
                return Err(aere_kit::Refusal(why));
            }
            kit.save_plugin_keys(&id, &keys)
        };
        self.with_kit(project, save).await.map(|_| ())
    }
}
