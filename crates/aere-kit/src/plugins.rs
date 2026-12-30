//! The plugins the person added to one project. Added once, every agent in the project uses what it can of them, and no other project hears
//! of them. Nothing is installed in an agent.
//!
//! ```text
//! <kits>/<project>/plugins.json          what they are and where they are from
//!                 /plugins/<id>/         the files of each
//! <copies>/<project>/<what>-plugin/      what an agent is given of one: read-only
//! <data>/<project>/<id>/                what its programs save for themselves; it goes with the plugin
//! ```
//!
//! Its MCP servers are tools of the project ([`crate::Tool::plugin`]), so that its keys are asked for once. Its skills go to every agent: to
//! Claude Code in the whole plugin, to the others beside the project's own. The rest (commands, helper agents, hooks, language servers) only
//! Claude Code has a use for.

use crate::contents::{Contents, PluginServer};
use crate::copies::{self, erase};
use crate::files::Files;
use crate::skills::{dashed, names};
use crate::take::{Entry, Kind};
use crate::tools::{Keys, PartOf, Tool};
use crate::{HALF_MADE, Kit, Refusal, no, read};
use aere_servers::Recipe;
use aere_servers::recipe::Places;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, PoisonError};
use uuid::Uuid;

pub const MAX_PLUGINS: usize = 20;

/// Where a plugin is offered: "claude", "codex", "antigravity", "directory" (Claude Code's second, much longer list, which anyone can be on),
/// "github:owner/name" (one the person added here), or "claude:name" (one they added to that agent).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Market(pub String);

impl Market {
    pub const CLAUDE: &str = "claude";
    pub const CODEX: &str = "codex";
    pub const ANTIGRAVITY: &str = "antigravity";
    pub const DIRECTORY: &str = "directory";

    pub fn of_repo(repo: &str) -> Self {
        Self(format!("github:{repo}"))
    }

    /// One the person added to an agent.
    pub fn own(agent: &str, name: &str) -> Self {
        Self(format!("{agent}:{name}"))
    }

    pub fn name(&self) -> &str {
        match self.0.as_str() {
            Self::CLAUDE => "Claude Code",
            Self::CODEX => "Codex",
            Self::ANTIGRAVITY => "Antigravity",
            Self::DIRECTORY => "Claude Code’s wider directory",
            other => other.split_once(':').map_or(other, |(_, name)| name),
        }
    }

    /// The agent it belongs to ("claude", "codex", "antigravity"). `None`: one the person added here.
    pub fn agent(&self) -> Option<&str> {
        match self.0.as_str() {
            Self::DIRECTORY => Some(Self::CLAUDE),
            other => {
                Some(other.split(':').next().unwrap_or(other)).filter(|name| *name != "github")
            }
        }
    }

    /// One of the lists that the agents' makers choose themselves.
    pub fn is_chosen(&self) -> bool {
        [Self::CLAUDE, Self::CODEX, Self::ANTIGRAVITY].contains(&self.0.as_str())
    }

    /// Whose files are taken when several offer the same plugin.
    pub fn order(&self) -> u8 {
        match self.0.as_str() {
            Self::CLAUDE => 0,
            Self::CODEX => 1,
            Self::ANTIGRAVITY => 2,
            Self::DIRECTORY => 4,
            _ => 3,
        }
    }
}

/// OpenAI's public repository of plugins.
pub const CODEX_REPO: &str = "openai/plugins";

/// Where a plugin's files are.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct Source {
    /// "owner/name" on GitHub. `None`: a zip of its own (`archive`), or a folder on this computer (in a marketplace the person added to Codex).
    pub repo: Option<String>,
    /// A commit, or a branch or tag; `None`: the newest. Of a zip: its SHA-256.
    pub version: Option<String>,
    /// The plugin's folder in the repository ("": all of it), or on this computer.
    pub path: String,
    /// The address of the plugin's zip in Antigravity's marketplace, with its version at the end ("…/notion.zip?v=0143…").
    pub archive: Option<String>,
}

impl Source {
    /// A commit's whole name, or a zip's SHA-256: what is there never changes.
    pub fn is_fixed(&self) -> bool {
        let long = if self.archive.is_some() { 64 } else { 40 };
        let is_hex = |c: u8| matches!(c, b'0'..=b'9' | b'a'..=b'f');
        let version = self.version.as_deref();
        version.is_some_and(|version| version.len() == long && version.bytes().all(is_hex))
    }

    /// Whether it is the same plugin's, in whichever version.
    pub fn is_same_place(&self, other: &Self) -> bool {
        let place = |of: &Self| {
            let archive = of.archive.as_deref();
            let archive = archive.map(|at| at.split('?').next().unwrap_or(at).to_owned());
            let names = of.path.split('/').filter(|name| !matches!(*name, "" | "."));
            let names: Vec<String> = names.map(str::to_owned).collect();
            (
                of.repo.as_ref().map(|repo| repo.to_lowercase()),
                archive,
                names,
            )
        };
        place(self) == place(other)
    }

    /// In OpenAI's repository, with no commit named.
    pub fn is_newest_of_openai(&self) -> bool {
        self.repo.as_deref() == Some(CODEX_REPO) && self.version.is_none()
    }

    /// The page a person can look at it on.
    pub fn page(&self) -> Option<String> {
        let repo = self.repo.as_deref()?;
        let mut page = url::Url::parse(&format!("https://github.com/{repo}")).ok()?;
        if !self.path.is_empty() || self.version.is_some() {
            let mut way = page.path_segments_mut().ok()?;
            way.extend(["tree", self.version.as_deref().unwrap_or("HEAD")]);
            way.extend(self.path.split('/').filter(|name| !name.is_empty()));
        }
        Some(page.into())
    }
}

/// Where one marketplace has a plugin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Offer {
    pub market: Market,
    pub source: Source,
    pub version: Option<String>,
    /// What the marketplace says is in it, as a plugin's own manifest would, for one whose files have none.
    pub manifest: Option<String>,
    /// What the plugin is called in that marketplace.
    #[serde(default)]
    pub slug: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plugin {
    /// Its folder's name.
    pub id: String,
    pub name: String,
    pub description: String,
    /// Its card in the marketplace, and which marketplace its files came from.
    pub listing: String,
    pub market: Market,
    pub source: Source,
    pub version: Option<String>,
    /// The version its marketplace said it was, which needn't be the one in its files.
    pub offered: Option<String>,
    pub contents: Contents,
    pub is_on: bool,
    /// Its marketplace's picture of it.
    #[serde(default)]
    pub logo: Option<String>,
}

impl Plugin {
    /// Whether the card called `listing`, with its files at `sources`, is about it. (A marketplace may keep several plugins in one folder, so
    /// the place alone doesn't tell; two cards with one name have where they are from after an "@".)
    pub fn is_one_of<'a>(
        &self,
        listing: &str,
        sources: impl IntoIterator<Item = &'a Source>,
    ) -> bool {
        let name = |listing: &str| listing.split('@').next().map(str::to_owned);
        let mut sources = sources.into_iter();
        name(listing) == name(&self.listing) && sources.any(|at| at.is_same_place(&self.source))
    }

    /// Whether `offer` is another version of it than this one: never what a marketplace has under its name from somewhere else. One that says
    /// neither which commit nor which version can't be told: then no.
    pub fn is_older(&self, offer: &Offer) -> bool {
        if offer.market != self.market || !offer.source.is_same_place(&self.source) {
            return false;
        }
        if offer.source.is_fixed() && self.source.is_fixed() {
            return offer.source.version != self.source.version;
        }
        let Some(new) = &offer.version else {
            return false;
        };
        // OpenAI's marketplace says the version in the plugin's own manifest, and names no commit: what was added is always the newest, and
        // the list may be the older of the two.
        if offer.source.is_newest_of_openai() {
            let had = self.offered.as_ref().or(self.version.as_ref());
            return had.is_some_and(|had| by_numbers(new, had) == Ordering::Greater);
        }
        self.offered.as_ref().is_some_and(|had| had != new)
    }
}

/// "1.10" is more than "1.9".
fn by_numbers(a: &str, b: &str) -> Ordering {
    let parts = |text: &str| -> Vec<(u64, String)> {
        let parts = text.split(|c: char| !c.is_ascii_alphanumeric());
        let part = |part: &str| {
            let end = part
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(part.len());
            (part[..end].parse().unwrap_or(0), part[end..].to_owned())
        };
        parts.map(part).collect()
    };
    parts(a).cmp(&parts(b))
}

/// What is to be added.
#[derive(Debug, Clone)]
pub struct Fetched {
    pub listing: String,
    pub name: String,
    pub description: String,
    pub logo: Option<String>,
    pub offer: Offer,
    /// Where its files really came from.
    pub source: Source,
    pub contents: Contents,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct List {
    plugins: Vec<Plugin>,
}

/// The plugin each project lost last, with its keys, to be put back. It is nowhere but here: none is left behind when Aere ends.
#[derive(Default)]
pub(crate) struct Taken(Mutex<HashMap<PathBuf, Last>>);

impl fmt::Debug for Taken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Taken")
    }
}

impl Taken {
    /// Where the files of all of them wait.
    pub(crate) fn files(&self) -> Vec<PathBuf> {
        let taken = lock(&self.0);
        taken.values().map(|last| last.files.clone()).collect()
    }
}

struct Last {
    time: u64,
    at: usize,
    plugin: Plugin,
    tools: Vec<Tool>,
    keys: BTreeMap<Uuid, Keys>,
    sign_ins: BTreeMap<Uuid, String>,
    /// Where its files wait.
    files: PathBuf,
}

/// A plugin that was taken out.
#[derive(Debug, PartialEq, Eq)]
pub struct PluginOut {
    /// For [`Kit::let_plugin_go`]: this one time.
    pub time: u64,
    pub tools: Vec<Uuid>,
    /// The sign-ins of the one taken out before it, which can't be put back any more, for whoever tells their services.
    pub gone: Vec<String>,
}

/// What a change leaves for others to do.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Changed {
    /// Tools that are gone or not as they were: whoever has one open ends it.
    pub tools: Vec<Uuid>,
    /// Sign-ins that are gone, for whoever tells their services.
    pub sign_ins: Vec<String>,
}

const GONE: &str = "This plugin isn’t in the project any more.";

impl Kit {
    fn plugins_folder(&self) -> PathBuf {
        self.folder.join("plugins")
    }

    pub fn plugins(&self) -> Result<Vec<Plugin>, Refusal> {
        match read(&self.folder.join("plugins.json"))? {
            // (Never written over when it can't be read: the person would lose the list.)
            Some(text) => serde_json::from_str::<List>(&text)
                .map(|list| list.plugins)
                .or_else(|err| no(format!("The project’s list of plugins is damaged: {err}"))),
            None => Ok(Vec::new()),
        }
    }

    fn save_plugins(&self, plugins: Vec<Plugin>) -> Result<(), Refusal> {
        self.make()?;
        let text = serde_json::to_vec_pretty(&List { plugins }).map_err(io::Error::other)?;
        let file = self.folder.join("plugins.json");
        Ok(loft_config::replace_private(&file, &text)?)
    }

    /// `work` changes the lists of plugins, tools and keys. When one of them can't be saved, none is changed.
    pub(crate) fn all_or_none<T>(
        &self,
        work: impl FnOnce() -> Result<T, Refusal>,
    ) -> Result<T, Refusal> {
        let files = ["plugins.json", "tools.json", "keys.json"].map(|name| self.folder.join(name));
        let mut before = Vec::new();
        for file in files {
            let text = read(&file)?;
            before.push((file, text));
        }
        work().inspect_err(|_| {
            for (file, text) in before {
                _ = match text {
                    Some(text) => loft_config::replace_private(&file, text.as_bytes()),
                    None => fs::remove_file(&file),
                };
            }
        })
    }

    /// The one the project has of card `listing` of the marketplace: by where its files are from, not only by what it is called.
    pub fn plugin_at(plugins: &[Plugin], listing: &str, sources: &[&Source]) -> Option<usize> {
        let is_it = |plugin: &Plugin| plugin.is_one_of(listing, sources.iter().copied());
        plugins.iter().position(is_it)
    }

    /// Adds `new`, whose files these are, or puts it in the place of the version the project has. `sources`: every place its card says it is
    /// at. `keys`: the ones typed for it.
    pub fn add_plugin(
        &self,
        new: &Fetched,
        files: &Files,
        sources: &[&Source],
        keys: &Keys,
    ) -> Result<Changed, Refusal> {
        self.make()?;
        loft_config::private_dir(&self.plugins_folder())?;
        // Outside the lock: it may be large, and nobody else knows of it.
        let making = self.aside();
        let made = copies::write(&files.entries(""), &making).map_err(Refusal::from);
        let made = made.and_then(|()| self.put_plugin(new, &making, sources, keys));
        if made.is_err() {
            _ = erase(&making);
        }
        made
    }

    fn put_plugin(
        &self,
        new: &Fetched,
        making: &Path,
        sources: &[&Source],
        keys: &Keys,
    ) -> Result<Changed, Refusal> {
        let _alone = self.alone();
        let mut plugins = self.plugins()?;
        let at = Self::plugin_at(&plugins, &new.listing, sources);
        if at.is_none() && plugins.len() >= MAX_PLUGINS {
            return no(format!("A project can have {MAX_PLUGINS} plugins."));
        }
        let folder = self.plugins_folder();
        let old = at.map(|at| plugins[at].clone());
        let id = match &old {
            Some(old) => old.id.clone(),
            None => {
                let (base, there) = (dashed(&new.listing), names(&folder)?);
                let is_free = |id: &String| {
                    !there.contains(id) && !plugins.iter().any(|plugin| plugin.id == *id)
                };
                let more = (2..).map(|n| format!("{base}-{n}"));
                std::iter::once(base.clone())
                    .chain(more)
                    .find(is_free)
                    .unwrap_or_default()
            }
        };
        let version = new
            .contents
            .version
            .clone()
            .or_else(|| new.offer.version.clone());
        let is_newest = new.offer.source.is_newest_of_openai();
        let offered = if is_newest {
            &version
        } else {
            &new.offer.version
        };
        let plugin = Plugin {
            id: id.clone(),
            name: new.name.clone(),
            description: new.description.clone(),
            listing: new.listing.clone(),
            market: new.offer.market.clone(),
            source: new.source.clone(),
            offered: offered.clone(),
            version,
            contents: new.contents.clone(),
            is_on: old.as_ref().is_none_or(|old| old.is_on),
            logo: new.logo.clone().or_else(|| old.as_ref()?.logo.clone()),
        };
        let mut tools = self.read_tools()?;
        let had: Vec<Tool> = (tools.tools.iter())
            .filter(|tool| tool.is_of(&id))
            .cloned()
            .collect();
        let servers = plugin.contents.servers.iter();
        let now: Vec<Tool> = servers
            .map(|server| {
                let is_it = |tool: &&Tool| {
                    let part = tool.plugin.as_ref();
                    part.is_some_and(|part| part.server == server.name)
                };
                as_tool(&plugin, server, had.iter().find(is_it))
            })
            .collect();
        // The keys: those typed now, and those it had. One may be for several of its servers.
        let mut kept = self.read_kept()?;
        let mut changed = Changed::default();
        for tool in &now {
            let was = had.iter().find(|had| had.id == tool.id);
            let old = kept.keys.remove(&tool.id).unwrap_or_default();
            let old = if was.is_some_and(|was| is_same_side(was, tool)) {
                old
            } else {
                Keys::new()
            };
            let value = |name: &String| keys.get(name).or_else(|| old.get(name)).cloned();
            let its = tool
                .key_names
                .iter()
                .filter_map(|name| Some((name.clone(), value(name)?)));
            let its: Keys = its.collect();
            if !its.is_empty() {
                kept.keys.insert(tool.id, its);
            }
        }
        for gone in &had {
            changed.tools.push(gone.id);
            let is_still = |tool: &&Tool| tool.id == gone.id;
            let still = now.iter().find(is_still);
            if still.is_none() {
                kept.keys.remove(&gone.id);
            }
            if still.is_none_or(|tool| tool.sign_in.is_none()) {
                changed.sign_ins.extend(kept.sign_ins.remove(&gone.id));
            }
        }
        // Its own stand together where the first of them was.
        let place = tools
            .tools
            .iter()
            .position(|tool| tool.is_of(&id))
            .unwrap_or(tools.tools.len());
        tools.tools.retain(|tool| !tool.is_of(&id));
        let place = place.min(tools.tools.len());
        tools.tools.splice(place..place, now);
        match at {
            Some(at) => plugins[at] = plugin,
            None => plugins.push(plugin),
        }
        // The files last but one: whatever the lists say then is there.
        let (to, aside) = (folder.join(&id), self.aside());
        let has_old = to.exists();
        if has_old {
            fs::rename(&to, &aside)?;
        }
        let done = fs::rename(making, &to)
            .map_err(Refusal::from)
            .and_then(|()| {
                self.all_or_none(|| {
                    self.save_kept(&kept)?;
                    self.save_tools(&tools)?;
                    self.save_plugins(plugins)
                })
            });
        if done.is_err() {
            // As it was.
            _ = fs::rename(&to, making);
            if has_old {
                _ = fs::rename(&aside, &to);
            }
        } else {
            _ = erase(&aside);
        }
        done.map(|()| changed)
    }

    /// New values for some of its keys. The tools that have one of them.
    pub fn save_plugin_keys(&self, id: &str, keys: &Keys) -> Result<Vec<Uuid>, Refusal> {
        let _alone = self.alone();
        let mut tools = self.read_tools()?;
        let mut kept = self.read_kept()?;
        let mut changed = Vec::new();
        for tool in tools.tools.iter_mut().filter(|tool| tool.is_of(id)) {
            let mut its = kept.keys.remove(&tool.id).unwrap_or_default();
            let before = its.clone();
            for name in &tool.key_names {
                if let Some(value) = keys.get(name) {
                    its.insert(name.clone(), value.clone());
                }
            }
            if its != before {
                changed.push(tool.id);
                // (Its last problem may have been the old key.)
                (tool.problem, tool.tool_count) = (None, None);
            }
            if !its.is_empty() {
                kept.keys.insert(tool.id, its);
            }
        }
        if !changed.is_empty() {
            self.all_or_none(|| {
                self.save_kept(&kept)?;
                self.save_tools(&tools)
            })?;
        }
        Ok(changed)
    }

    /// The names of the keys that `new` would have from the version the project has, so that they needn't be typed again.
    pub fn keys_that_stay(&self, id: &str, new: &Contents) -> Result<Vec<String>, Refusal> {
        let (tools, kept) = (self.read_tools()?.tools, self.read_kept()?.keys);
        let mut names = new.key_names();
        names.retain(|name| {
            let mut asks =
                (new.servers.iter()).filter(|server| server.recipe.key_names().contains(name));
            asks.all(|server| {
                let is_it = |tool: &&Tool| {
                    let part = tool.plugin.as_ref().filter(|part| part.id == id);
                    part.is_some_and(|part| part.server == server.name)
                };
                let Some(tool) = tools.iter().find(is_it) else {
                    return false;
                };
                let value = kept.get(&tool.id).and_then(|keys| keys.get(name));
                let is_there = value.is_some_and(|value| !value.is_empty());
                is_there
                    && is_same_recipient(
                        &tool.plugin.as_ref().expect("its own").recipe,
                        &server.recipe,
                    )
            })
        });
        Ok(names)
    }

    /// The values of its keys that are there, by name.
    pub fn plugin_keys(&self, id: &str) -> Result<Keys, Refusal> {
        let tools = self.read_tools()?.tools;
        let mut kept = self.read_kept()?.keys;
        let its = tools.iter().filter(|tool| tool.is_of(id));
        let keys = its.filter_map(|tool| kept.remove(&tool.id)).flatten();
        Ok(keys.filter(|(_, value)| !value.is_empty()).collect())
    }

    /// Turns it on or off, with its tools.
    pub fn turn_plugin(&self, id: &str, is_on: bool) -> Result<Vec<Uuid>, Refusal> {
        let _alone = self.alone();
        let mut plugins = self.plugins()?;
        let Some(plugin) = plugins.iter_mut().find(|plugin| plugin.id == id) else {
            return no(GONE);
        };
        plugin.is_on = is_on;
        let mut tools = self.read_tools()?;
        let its = tools.tools.iter_mut().filter(|tool| tool.is_of(id));
        let its = its.map(|tool| {
            tool.is_on = is_on;
            tool.id
        });
        let its = its.collect();
        self.all_or_none(|| {
            self.save_plugins(plugins)?;
            self.save_tools(&tools)
        })?;
        Ok(its)
    }

    /// Takes it out, with its tools and their keys. The last one can be put back until Aere ends. `None`: it was gone already.
    pub fn remove_plugin(&self, id: &str) -> Result<Option<PluginOut>, Refusal> {
        let _alone = self.alone();
        let mut plugins = self.plugins()?;
        let Some(at) = plugins.iter().position(|plugin| plugin.id == id) else {
            return Ok(None);
        };
        let plugin = plugins.remove(at);
        let mut tools = self.read_tools()?;
        let (its, others): (Vec<Tool>, _) =
            tools.tools.into_iter().partition(|tool| tool.is_of(id));
        tools.tools = others;
        let mut kept = self.read_kept()?;
        let (mut keys, mut sign_ins) = (BTreeMap::new(), BTreeMap::new());
        for tool in &its {
            keys.extend(kept.keys.remove_entry(&tool.id));
            sign_ins.extend(kept.sign_ins.remove_entry(&tool.id));
        }
        // The list first: a plugin in it always has its tools and its files.
        self.all_or_none(|| {
            self.save_plugins(plugins)?;
            self.save_tools(&tools)?;
            match keys.is_empty() && sign_ins.is_empty() {
                true => Ok(()),
                false => self.save_kept(&kept),
            }
        })?;
        let files = self.aside();
        // (They may be gone already.)
        _ = fs::rename(self.plugins_folder().join(id), &files);
        static TIMES: AtomicU64 = AtomicU64::new(0);
        let time = TIMES.fetch_add(1, Relaxed);
        let ids = its.iter().map(|tool| tool.id).collect();
        let last = Last {
            time,
            at,
            plugin,
            tools: its,
            keys,
            sign_ins,
            files,
        };
        let before = lock(&self.taken_plugins.0).insert(self.folder.clone(), last);
        let gone = before.map(over).unwrap_or_default();
        Ok(Some(PluginOut {
            time,
            tools: ids,
            gone,
        }))
    }

    pub fn put_plugin_back(&self, id: &str) -> Result<(), Refusal> {
        let _alone = self.alone();
        let mut plugins = self.plugins()?;
        let is_back = plugins.iter().any(|plugin| plugin.id == id);
        let mut taken = lock(&self.taken_plugins.0);
        let Some(last) = taken.get(&self.folder).filter(|last| last.plugin.id == id) else {
            return match is_back {
                true => Ok(()),
                false => no("It can’t be put back any more. Add it again."),
            };
        };
        let (listing, source) = (&last.plugin.listing, &last.plugin.source);
        let is_there = |plugin: &Plugin| plugin.id == id || plugin.is_one_of(listing, [source]);
        if plugins.len() >= MAX_PLUGINS || plugins.iter().any(is_there) {
            return no("Another plugin took its place.");
        }
        let place = self.plugins_folder().join(id);
        fs::rename(&last.files, &place)?;
        let done = self.all_or_none(|| {
            let mut kept = self.read_kept()?;
            kept.keys.extend(last.keys.clone());
            kept.sign_ins.extend(last.sign_ins.clone());
            if !last.keys.is_empty() || !last.sign_ins.is_empty() {
                self.save_kept(&kept)?;
            }
            let mut tools = self.read_tools()?;
            tools.tools.extend(last.tools.iter().cloned());
            self.save_tools(&tools)?;
            plugins.insert(last.at.min(plugins.len()), last.plugin.clone());
            self.save_plugins(plugins)
        });
        match done {
            Ok(()) => drop(taken.remove(&self.folder)),
            Err(_) => _ = fs::rename(&place, &last.files),
        }
        done
    }

    /// What was taken out at that time can't be put back any more: its files and its keys go for good. Gives back its sign-ins, for whoever
    /// tells their services.
    pub fn let_plugin_go(&self, time: u64) -> Vec<String> {
        let mut taken = lock(&self.taken_plugins.0);
        if (taken.get(&self.folder)).is_none_or(|last| last.time != time) {
            return Vec::new();
        }
        let last = taken.remove(&self.folder);
        drop(taken);
        last.map(over).unwrap_or_default()
    }

    /// The sign-ins of the plugin that could be put back, of a project that goes.
    pub(crate) fn taken_sign_ins(&self) -> Vec<String> {
        let taken = lock(&self.taken_plugins.0);
        let last = taken.get(&self.folder).into_iter();
        last.flat_map(|last| last.sign_ins.values().cloned())
            .collect()
    }

    pub(crate) fn forget_taken_plugins(&self) {
        lock(&self.taken_plugins.0).remove(&self.folder);
    }

    /// A name nothing has yet, for what is on its way in or out.
    fn aside(&self) -> PathBuf {
        let name = format!("{HALF_MADE}{}", Uuid::new_v4());
        self.plugins_folder().join(name)
    }

    /// Of all there are, and of the one that could be put back.
    pub(crate) fn plugin_ids(&self) -> Result<Vec<String>, Refusal> {
        let taken = lock(&self.taken_plugins.0);
        let last = taken.get(&self.folder).map(|last| last.plugin.id.clone());
        let there = self.plugins()?.into_iter().map(|plugin| plugin.id);
        Ok(there.chain(last).collect())
    }

    pub(crate) fn plugin_files(&self, id: &str) -> PathBuf {
        self.plugins_folder().join(id)
    }

    pub fn plugin(&self, id: &str) -> Result<Plugin, Refusal> {
        let mut plugins = self.plugins()?.into_iter();
        plugins
            .find(|plugin| plugin.id == id)
            .ok_or(Refusal(GONE.into()))
    }
}

/// Whether a key that was given to one is for the other too. A plugin's next version may be somebody else's: what was given to one web
/// address never goes to another, nor to a program instead.
fn is_same_recipient(old: &Recipe, new: &Recipe) -> bool {
    old.is_web() == new.is_web()
        && old.host() == new.host()
        && old.address_name() == new.address_name()
}

fn is_same_side(old: &Tool, new: &Tool) -> bool {
    match (&old.plugin, &new.plugin) {
        (Some(old), Some(new)) => is_same_recipient(&old.recipe, &new.recipe),
        _ => false,
    }
}

/// Nobody can have it back.
fn over(last: Last) -> Vec<String> {
    _ = erase(&last.files);
    last.sign_ins.into_values().collect()
}

fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One of its servers as a tool of the project: the one it was (its id, and so its name for agents and its keys, stay), or new.
fn as_tool(plugin: &Plugin, server: &PluginServer, old: Option<&Tool>) -> Tool {
    let name = match plugin.contents.servers.len() {
        1 => plugin.name.clone(),
        _ => format!("{} {}", plugin.name, server.name),
    };
    let was = old
        .and_then(|old| old.plugin.as_ref())
        .map(|part| &part.recipe);
    let is_same = was == Some(&server.recipe);
    let is_there = was.is_some_and(|was| was.url == server.recipe.url);
    let same = old.filter(|_| is_same);
    Tool {
        id: old.map_or_else(Uuid::new_v4, |old| old.id),
        name,
        target: server.recipe.target(),
        key_names: server.recipe.key_names(),
        is_on: plugin.is_on,
        tool_count: same.and_then(|old| old.tool_count),
        problem: same.and_then(|old| old.problem.clone()),
        starts_clear_problem: same.is_some_and(|old| old.starts_clear_problem),
        // (A sign-in is to one address.)
        sign_in: old.filter(|_| is_there).and_then(|old| old.sign_in.clone()),
        plugin: Some(PartOf {
            id: plugin.id.clone(),
            server: server.name.clone(),
            recipe: server.recipe.clone(),
        }),
        origin: None,
        lacks_keys: false,
    }
}

/// What a plugin's skills say of where they are, filled in for an agent that isn't told by itself.
pub(crate) fn told(entries: &mut [Entry], places: &Places) {
    let words = |path: &Path| path.to_string_lossy().into_owned();
    let (root, data) = (words(&places.root), words(&places.data));
    for entry in entries {
        let is_text = entry.path.to_lowercase().ends_with(".md");
        if let Kind::File { bytes, .. } = &mut entry.kind
            && is_text
            && let Ok(text) = std::str::from_utf8(bytes)
            && text.contains("${")
        {
            let text = text
                .replace("${CLAUDE_PLUGIN_ROOT}", &root)
                .replace("${PLUGIN_ROOT}", &root);
            *bytes = text.replace("${CLAUDE_PLUGIN_DATA}", &data).into_bytes();
        }
    }
}
