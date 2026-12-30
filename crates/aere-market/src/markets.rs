//! Asks each agent for its marketplace, and keeps what they say while Aere runs. Only when the person has the marketplace open.
//!
//! ```text
//! Claude Code   its marketplace file on GitHub (so it is there without Claude Code too), then `claude plugin list --available --json` for
//!               how often each was installed and the wider directory
//! Codex         OpenAI's public repository of plugins on GitHub, with or without Codex; and `plugin/list` of `codex app-server` for the
//!               marketplaces the person added to Codex. (Its own isn't asked for there: Codex would ask OpenAI's server, slowly, and names
//!               no files another agent could have.)
//! Antigravity   its two marketplace files on Google's server, with or without Antigravity
//! others        a repository on GitHub with a marketplace file, added by the person; kept by name, for every project
//! ```
//!
//! The lists arrive one by one, so the first can be used while a slower one is on its way. One that can't be read is said by name, and the
//! others stay. Each is kept for an hour, the agents' own until a marketplace is opened again; one that couldn't be read is asked again two
//! minutes later at the earliest.

use crate::catalog::{self, ANTIGRAVITY_FILES, CLAUDE_REPO, CODEX_FILE, FILES, Listing};
use crate::look::Archives;
use crate::web::{Failure, Patience, Web, get};
use aere_kit::{CODEX_REPO, Market, Offer, Plugin, Refusal};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

pub const MAX_ADDED: usize = 20;
const MAX_LIST: u64 = 20 * 1024 * 1024;
const MAX_MANIFEST: u64 = 2 * 1024 * 1024;
/// How many lists, and how many manifests of Codex's, are asked for at a time.
const LISTS_AT_ONCE: usize = 6;
/// The lists that the agents' programs say themselves.
const AGENTS_OWN: [&str; 2] = ["claude-list", "codex-own"];
const MANIFESTS_AT_ONCE: usize = 8;

/// What the agents' own programs on this computer say of the marketplaces they have. `Ok(None)`: the agent isn't here.
pub trait Own: Send + Sync {
    /// `claude plugin list --available --json`, with `marketplaces`: `claude plugin marketplace list --json`
    fn claude(&self) -> Result<Option<Value>, String>;
    /// The answer to `plugin/list` of `codex app-server`, with `{"marketplaceKinds": ["local"]}`.
    fn codex(&self) -> Result<Option<Value>, String>;
}

/// How long things are kept.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Times {
    pub kept_for: Duration,
    /// What the agents say of their own marketplaces, once one is opened again.
    pub own_kept_for: Duration,
    /// One that couldn't be read, or not all of it.
    pub asked_again_after: Duration,
    /// Codex's manifests, all together.
    pub manifests: Duration,
    /// Before a busy server is asked again.
    pub rest: Duration,
}

impl Default for Times {
    fn default() -> Self {
        Self {
            kept_for: Duration::from_secs(3600),
            own_kept_for: Duration::from_secs(30),
            asked_again_after: Duration::from_secs(120),
            manifests: Duration::from_secs(40),
            rest: Patience::LONG.rest,
        }
    }
}

type Hears = Box<dyn Fn() + Send + Sync>;

pub struct Markets {
    web: Arc<dyn Web>,
    own: Arc<dyn Own>,
    archives: Arc<Archives>,
    /// Where the marketplaces the person added are kept.
    file: PathBuf,
    pub(crate) times: Times,
    /// Is told of every change.
    hears: Hears,
    state: Mutex<State>,
    /// Held while the lists are put together, so that the last to do it has them all.
    joining: Mutex<()>,
}

impl fmt::Debug for Markets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Markets")
    }
}

#[derive(Default)]
struct State {
    cards: Arc<Vec<Listing>>,
    lists: BTreeMap<String, Arc<Vec<Listing>>>,
    read_at: HashMap<String, Instant>,
    failures: HashMap<String, (Market, Instant)>,
    /// How many lists are on their way.
    going: usize,
    /// The marketplace that was taken out last, where it was, and its list.
    taken: Option<Taken>,
}

struct Taken {
    repo: String,
    at: usize,
    list: Option<Arc<Vec<Listing>>>,
}

/// One list to ask for.
#[derive(Clone)]
pub(crate) struct Ask {
    key: String,
    market: Market,
    from: From,
}

#[derive(Clone)]
enum From {
    Repo(String),
    Antigravity(&'static str),
    ClaudeList,
    Codex,
    CodexList,
}

/// What was read. `is_whole`: false, some of it is missing, and is asked for again soon.
struct Reading {
    list: Vec<Listing>,
    is_whole: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct Added {
    github: Vec<String>,
}

fn broken() -> Refusal {
    Refusal("It has no marketplace Aere can read.".into())
}

impl Markets {
    pub fn new(
        file: PathBuf,
        web: Arc<dyn Web>,
        own: Arc<dyn Own>,
        archives: Arc<Archives>,
        hears: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Self {
            web,
            own,
            archives,
            file,
            times: Times::default(),
            hears: Box::new(hears),
            state: Mutex::default(),
            joining: Mutex::default(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Everything that is known now, as one list.
    pub fn cards(&self) -> Arc<Vec<Listing>> {
        self.state().cards.clone()
    }

    /// Whether more is on its way.
    pub fn is_loading(&self) -> bool {
        self.state().going > 0
    }

    /// Marketplaces that couldn't be read, with nothing older to show.
    pub fn failed(&self) -> Vec<Market> {
        let state = self.state();
        let failed = state.failures.iter();
        let failed = failed.filter(|(key, _)| !state.lists.contains_key(*key));
        let mut failed: Vec<Market> = failed.map(|(_, (market, _))| market.clone()).collect();
        failed.sort_by_key(|market| (market.order(), market.name().to_owned()));
        failed.dedup();
        failed
    }

    /// The card of a plugin a project has: by where its files are from, for another may have its name by now.
    pub fn card_of(&self, plugin: &Plugin) -> Option<Listing> {
        let cards = self.cards();
        let is_its = |card: &&Listing| card.is_of(plugin);
        let by_name = cards.iter().find(|card| card.id == plugin.listing);
        let card = by_name
            .filter(is_its)
            .or_else(|| cards.iter().find(is_its))?;
        Some(card.clone())
    }

    /// The version of `plugin` its own marketplace has now, when that is another one than the project's.
    pub fn update_for(&self, plugin: &Plugin) -> Option<Offer> {
        let card = self.card_of(plugin)?;
        card.offers.into_iter().find(|offer| plugin.is_older(offer))
    }

    // -- asking ------------------------------------------------------------------

    pub(crate) fn asks(&self) -> Vec<Ask> {
        let ask = |key: &str, market: &str, from| Ask {
            key: key.to_owned(),
            market: Market(market.to_owned()),
            from,
        };
        let mut asks = vec![
            ask("claude", Market::CLAUDE, From::Repo(CLAUDE_REPO.into())),
            ask("codex", Market::CODEX, From::Codex),
        ];
        for file in ANTIGRAVITY_FILES {
            asks.push(ask(file, Market::ANTIGRAVITY, From::Antigravity(file)));
        }
        asks.push(ask(AGENTS_OWN[0], Market::DIRECTORY, From::ClaudeList));
        let own = "codex:your own Codex marketplaces";
        asks.push(ask(AGENTS_OWN[1], own, From::CodexList));
        asks.extend(self.added().into_iter().map(|repo| Ask {
            key: key_of(&repo),
            market: Market::of_repo(&repo),
            from: From::Repo(repo),
        }));
        asks
    }

    /// A marketplace is opened: asks for the lists that are due, and for the agents' own unless they were read just now. (The person may have
    /// added a marketplace to one of them in a terminal.)
    pub fn open(self: &Arc<Self>) {
        {
            let mut state = self.state();
            if state.going == 0 {
                let kept_for = self.times.own_kept_for;
                let is_kept = |key: &str| !AGENTS_OWN.contains(&key);
                (state.read_at).retain(|key, at| is_kept(key) || at.elapsed() < kept_for);
            }
        }
        self.load();
    }

    /// Asks for the lists that are due, on threads of its own. Nothing happens while some are on their way.
    pub fn load(self: &Arc<Self>) {
        let mut asks = self.asks();
        {
            let mut state = self.state();
            if state.going > 0 {
                return;
            }
            asks.retain(|ask| match state.failures.get(&ask.key) {
                Some((_, at)) => at.elapsed() >= self.times.asked_again_after,
                None => (state.read_at.get(&ask.key))
                    .is_none_or(|at| at.elapsed() >= self.times.kept_for),
            });
            if asks.is_empty() {
                return;
            }
            state.going = asks.len();
            for ask in &asks {
                state.failures.remove(&ask.key);
            }
        }
        (self.hears)();
        let (count, mut started) = (asks.len().min(LISTS_AT_ONCE), 0);
        let asks = Arc::new(Mutex::new(VecDeque::from(asks)));
        for _ in 0..count {
            let (markets, asks) = (self.clone(), asks.clone());
            let read_all = move || {
                loop {
                    let next = asks
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .pop_front();
                    let Some(ask) = next else { return };
                    markets.read(&ask);
                }
            };
            let thread = std::thread::Builder::new().name("marketplace".into());
            match thread.spawn(read_all) {
                Ok(_) => started += 1,
                Err(err) => tracing::warn!(%err, "a marketplace can't be asked"),
            }
        }
        if started == 0 {
            let asks = std::mem::take(&mut *asks.lock().unwrap_or_else(PoisonError::into_inner));
            self.give_up(asks);
        }
    }

    /// The same for what the agents say of their own marketplaces, however lately they were asked: the person changed them.
    pub fn ask_agents_again(self: &Arc<Self>) {
        {
            let mut state = self.state();
            for key in AGENTS_OWN {
                state.failures.remove(key);
                state.read_at.remove(key);
            }
        }
        self.load();
    }

    /// Nobody takes `asks`: like lists that couldn't be read, they aren't asked for again at once.
    pub(crate) fn give_up(&self, asks: impl IntoIterator<Item = Ask>) {
        {
            let (mut state, now) = (self.state(), Instant::now());
            for ask in asks {
                state.failures.insert(ask.key, (ask.market, now));
            }
            state.going = 0;
        }
        (self.hears)();
    }

    fn read(&self, ask: &Ask) {
        // (A panic in what reads a stranger's file mustn't leave the marketplace loading for ever.)
        let reading = std::panic::AssertUnwindSafe(|| self.reading(ask));
        let reading = std::panic::catch_unwind(reading).unwrap_or_else(|_| Err(broken()));
        let now = Instant::now();
        {
            let mut state = self.state();
            // (Held with it: nobody takes it out in between.)
            let is_there = match &ask.from {
                From::Repo(repo) if ask.key != "claude" => self.added().contains(repo),
                _ => true,
            };
            match reading {
                // (The person took it out meanwhile.)
                _ if !is_there => {}
                Ok(reading) => {
                    state.read_at.insert(ask.key.clone(), now);
                    if let Some(reading) = reading {
                        if !reading.is_whole {
                            let failure = (ask.market.clone(), now);
                            state.failures.insert(ask.key.clone(), failure);
                        }
                        let offers = |list: &[Listing]| -> Vec<Offer> {
                            let all = list.iter().flat_map(|card| &card.offers);
                            all.cloned().collect()
                        };
                        let new = offers(&reading.list);
                        let list = Arc::new(reading.list);
                        let old = state.lists.insert(ask.key.clone(), list);
                        // (The next card has files at least as new as what the list says.)
                        if old.is_none_or(|old| offers(&old) != new) {
                            self.archives.tidy(true);
                        }
                    }
                }
                // (An older list is better than none.)
                Err(why) => {
                    tracing::info!(market = ask.key, %why, "a marketplace can't be read");
                    let failure = (ask.market.clone(), now);
                    state.failures.insert(ask.key.clone(), failure);
                }
            }
        }
        self.join();
        self.state().going -= 1;
        (self.hears)();
    }

    fn join(&self) {
        let _one = self.joining.lock().unwrap_or_else(PoisonError::into_inner);
        let lists: Vec<_> = self.state().lists.values().cloned().collect();
        let cards = catalog::merged(lists.iter().map(|list| &list[..]));
        self.state().cards = Arc::new(cards);
    }

    fn patience(&self) -> Patience {
        Patience {
            rest: self.times.rest,
            ..Patience::LONG
        }
    }

    fn json(&self, address: &str, limit: u64, patience: Patience) -> Result<Value, Failure> {
        let mut bytes = Vec::new();
        get(&*self.web, address, limit, &mut bytes, patience, &|| false)?;
        // (Something else than it should be is no answer.)
        Ok(serde_json::from_slice(&bytes).unwrap_or_default())
    }

    /// `None`: its agent isn't on this computer.
    fn reading(&self, ask: &Ask) -> Result<Option<Reading>, Refusal> {
        let list = match &ask.from {
            From::Repo(repo) => self.file_of(repo, &ask.market)?,
            From::Antigravity(file) => {
                let list = catalog::antigravity(&self.json(file, MAX_LIST, self.patience())?);
                if list.is_empty() {
                    return Err(broken());
                }
                list
            }
            From::Codex => return self.codex().map(Some),
            From::ClaudeList => match self.own.claude().map_err(Refusal)? {
                Some(said) => catalog::claude_list(&said, &catalog::read_file),
                None => return Ok(None),
            },
            From::CodexList => match self.own.codex().map_err(Refusal)? {
                Some(said) => catalog::codex_list(&said),
                None => return Ok(None),
            },
        };
        let is_whole = true;
        Ok(Some(Reading { list, is_whole }))
    }

    /// A marketplace file, wherever the repository has it.
    fn file_of(&self, repo: &str, market: &Market) -> Result<Vec<Listing>, Refusal> {
        let mut last = broken();
        for path in FILES {
            match self.json(&catalog::raw(repo, path), MAX_LIST, self.patience()) {
                Ok(said) => {
                    let list = catalog::file(&said, market, repo, None);
                    if !list.is_empty() {
                        return Ok(list);
                    }
                }
                Err(failure) => last = failure.into(),
            }
        }
        Err(last)
    }

    /// OpenAI's public marketplace: its file, and each plugin's manifest, which has the words and the picture for people. One whose manifest
    /// can't be read is as it was, or has only its name; then the reading isn't whole. After an answer that says it was asked too often, no more
    /// are asked for.
    fn codex(&self) -> Result<Reading, Refusal> {
        let file = catalog::raw(CODEX_REPO, CODEX_FILE);
        let said = self.json(&file, MAX_LIST, self.patience())?;
        let end = Instant::now() + self.times.manifests;
        let paths = catalog::codex_manifests(&said);
        let count = paths.len();
        let (rest, found) = (
            Mutex::new(VecDeque::from(paths)),
            Mutex::new(HashMap::new()),
        );
        let lock = || rest.lock().unwrap_or_else(PoisonError::into_inner);
        let patience = Patience {
            is_stubborn: false,
            ..self.patience()
        };
        let read_some = || {
            while Instant::now() < end {
                let Some(path) = lock().pop_front() else {
                    return;
                };
                let address = catalog::raw(CODEX_REPO, &path);
                let manifest = match self.json(&address, MAX_MANIFEST, patience) {
                    Ok(manifest) => manifest,
                    // (It has none: that is all there is to know.)
                    Err(Failure::NotThere) => json!({}),
                    Err(Failure::TooOften) => return lock().clear(),
                    Err(_) => continue,
                };
                let mut found = found.lock().unwrap_or_else(PoisonError::into_inner);
                found.insert(path, manifest);
            }
        };
        std::thread::scope(|scope| {
            for _ in 0..MANIFESTS_AT_ONCE.min(count) {
                scope.spawn(read_some);
            }
        });
        let found = found.into_inner().unwrap_or_else(PoisonError::into_inner);
        if found.is_empty() {
            return Err(broken());
        }
        let older = self.state().lists.get("codex").cloned();
        let older = older.as_deref().map_or(&[][..], |older| older);
        Ok(Reading {
            list: catalog::codex_public(&said, &found, older),
            is_whole: found.len() == count,
        })
    }

    // -- marketplaces the person added -----------------------------------------------

    /// "owner/name" of each, as they were added.
    pub fn added(&self) -> Vec<String> {
        let kept = std::fs::read(&self.file).ok();
        let kept = kept.and_then(|kept| serde_json::from_slice::<Added>(&kept).ok());
        let mut added = kept.unwrap_or_default().github;
        // (Whatever the file says, it is one that can be asked for.)
        added.retain(|repo| catalog::repo(repo).as_ref() == Some(repo));
        added.truncate(MAX_ADDED);
        added
    }

    fn write(&self, github: Vec<String>) -> Result<(), Refusal> {
        if let Some(folder) = self.file.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let text = serde_json::to_vec(&Added { github }).map_err(std::io::Error::other)?;
        Ok(loft_config::replace_private(&self.file, &text)?)
    }

    /// Adds the marketplace at `typed` ("owner/name", or its page on GitHub), after a look whether it is one. Its name, or why it can't be.
    pub fn add(&self, typed: &str) -> Result<String, Refusal> {
        let no = |why: &str| Err(Refusal(why.into()));
        if typed.contains('#') {
            return no("Leave out what follows the #: Aere reads a repository as it is now.");
        }
        let Some(repo) = catalog::repo(typed) else {
            return no("Type a repository on GitHub, like owner/name.");
        };
        if repo.eq_ignore_ascii_case(CLAUDE_REPO) {
            return no("Claude Code’s own marketplace is here already.");
        }
        let may_add = || {
            let added = self.added();
            if added.iter().any(|own| own.eq_ignore_ascii_case(&repo)) {
                return Err(Refusal(format!("{repo} is here already.")));
            }
            if added.len() >= MAX_ADDED {
                let why = format!("Aere can keep {MAX_ADDED} marketplaces. Remove one first.");
                return Err(Refusal(why));
            }
            Ok(added)
        };
        may_add()?;
        let list = self.file_of(&repo, &Market::of_repo(&repo));
        let list = list.map_err(|why| {
            Refusal(match why == Failure::Moved.into() {
                true => format!("{repo} has another name on GitHub now. Type that one."),
                false => format!("{repo} has no marketplace Aere can read."),
            })
        })?;
        {
            let mut state = self.state();
            // (Two windows can add one at the same time.)
            let mut added = may_add()?;
            added.push(repo.clone());
            self.write(added)?;
            let key = key_of(&repo);
            state.failures.remove(&key);
            state.read_at.insert(key.clone(), Instant::now());
            state.lists.insert(key, Arc::new(list));
        }
        // (Its files as they are now, too.)
        self.archives.tidy(true);
        self.join();
        (self.hears)();
        Ok(repo)
    }

    /// Its plugins stay in the projects that have them.
    pub fn remove(&self, repo: &str) -> Result<(), Refusal> {
        {
            let mut state = self.state();
            let mut added = self.added();
            let Some(at) = added.iter().position(|own| own == repo) else {
                return Ok(());
            };
            added.remove(at);
            self.write(added)?;
            let key = key_of(repo);
            let list = state.lists.remove(&key);
            state.failures.remove(&key);
            state.read_at.remove(&key);
            let repo = repo.to_owned();
            state.taken = Some(Taken { repo, at, list });
        }
        self.join();
        (self.hears)();
        Ok(())
    }

    /// Undoes the last [`Self::remove`].
    pub fn put_back(&self, repo: &str) -> Result<(), Refusal> {
        {
            let mut state = self.state();
            let taken = state.taken.take_if(|taken| taken.repo == repo);
            let Some(Taken { at, list, .. }) = taken else {
                return Err(Refusal("It can’t be put back any more.".into()));
            };
            let mut added = self.added();
            if added.iter().any(|own| own.eq_ignore_ascii_case(repo)) {
                return Ok(());
            }
            if added.len() >= MAX_ADDED {
                let why = format!("Aere can keep {MAX_ADDED} marketplaces. Remove one first.");
                return Err(Refusal(why));
            }
            added.insert(at.min(added.len()), repo.to_owned());
            self.write(added)?;
            // (Without its list it is asked for at the next look.)
            if let Some(list) = list {
                state.read_at.insert(key_of(repo), Instant::now());
                state.lists.insert(key_of(repo), list);
            }
        }
        self.join();
        (self.hears)();
        Ok(())
    }
}

fn key_of(repo: &str) -> String {
    format!("github:{repo}")
}
