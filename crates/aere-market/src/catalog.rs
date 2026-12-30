//! The agents' own marketplaces as one list. Aere has no list of its own: every plugin here is one that Claude Code, Codex or Antigravity
//! offers, or that a marketplace the person added does.
//!
//! This reads what each of them says (no network, no programs) and puts it together: a plugin that several offer is one card, with where each
//! of them has its files ([`Offer`]).

use crate::pictures::is_web;
use aere_kit::{CODEX_REPO, Market, Offer, Plugin, Refusal, Source, line, parts};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use url::Url;

/// Claude Code's own marketplace.
pub const CLAUDE_REPO: &str = "anthropics/claude-plugins-official";
/// Where a repository says that it is a marketplace, as Claude Code and as Codex write it.
pub const FILES: [&str; 2] = [
    ".claude-plugin/marketplace.json",
    ".agents/plugins/marketplace.json",
];
/// OpenAI's marketplace file for anyone: the plugins that need no ChatGPT account.
pub const CODEX_FILE: &str = ".agents/plugins/api_marketplace.json";
const ANTIGRAVITY: &str = "https://www.gstatic.com/antigravity/";
/// Antigravity's two marketplace files: Google's own plugins, and its partners'.
pub const ANTIGRAVITY_FILES: [&str; 2] = [
    "https://www.gstatic.com/antigravity/plugins/marketplace.json",
    "https://www.gstatic.com/antigravity/plugins-partners/marketplace.json",
];
/// No list is longer.
const MAX_LISTED: usize = 20_000;

/// What a file of a public repository is at, as it is now.
pub fn raw(repo: &str, path: &str) -> String {
    let mut url = Url::parse("https://raw.githubusercontent.com").expect("an address");
    if let Ok(mut way) = url.path_segments_mut() {
        way.extend(repo.split('/'))
            .push("HEAD")
            .extend(path.split('/'));
    }
    url.into()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Work,
    Design,
    Data,
    Coding,
    Writing,
}

/// One card of the marketplace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    pub id: String,
    pub name: String,
    pub description: String,
    pub maker: Option<String>,
    pub kind: Option<Kind>,
    pub homepage: Option<String>,
    /// How often Claude Code says it was installed.
    pub installs: u64,
    /// Its marketplace's picture of it: an address, or a file on this computer.
    pub logo: Option<String>,
    /// The preferred one first.
    pub offers: Vec<Offer>,
    /// What the other marketplaces say it does, where that isn't [`Self::description`], by the marketplace.
    pub words: BTreeMap<String, String>,
}

impl Listing {
    pub fn is_in(&self, market: &Market) -> bool {
        self.offers.iter().any(|offer| offer.market == *market)
    }

    /// Whether it is about `plugin`, which a project has.
    pub fn is_of(&self, plugin: &Plugin) -> bool {
        plugin.is_one_of(&self.id, self.offers.iter().map(|offer| &offer.source))
    }

    /// What `market` says it does.
    pub fn said_in(&self, market: &Market) -> &str {
        self.words.get(&market.0).unwrap_or(&self.description)
    }

    /// "From Claude Code · also in Codex": the first is the one that is added.
    pub fn from(&self, first: &Market) -> String {
        let is_of = |name: &str| self.offers.iter().any(|offer| offer.market.0 == name);
        let others = self
            .offers
            .iter()
            .map(|offer| &offer.market)
            .filter(|market| {
                *market != first && (market.0 != Market::DIRECTORY || !is_of(Market::CLAUDE))
            });
        let others: Vec<&str> = others.map(Market::name).collect();
        match others.is_empty() {
            true => format!("From {}", first.name()),
            false => format!("From {} · also in {}", first.name(), others.join(", ")),
        }
    }
}

/// "owner/name" from the ways a marketplace writes a GitHub address. `None`: it is something else.
pub fn repo(address: &str) -> Option<String> {
    let mut text = address.trim();
    for before in ["git+", "https://", "http://", "ssh://", "git@", "www."] {
        let start = text.get(..before.len());
        if start.is_some_and(|start| start.eq_ignore_ascii_case(before)) {
            text = &text[before.len()..];
        }
    }
    const HOST: &str = "github.com";
    if text
        .get(..HOST.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(HOST))
    {
        text = text[HOST.len()..].strip_prefix(['/', ':'])?;
    } else if address.contains([':', '@']) {
        return None;
    }
    let mut text = text.trim_end_matches('/');
    if text.len() > 4
        && text
            .get(text.len() - 4..)
            .is_some_and(|end| end.eq_ignore_ascii_case(".git"))
    {
        text = &text[..text.len() - 4];
    }
    let (owner, name) = text.split_once('/')?;
    let is_owner = |c: char| c.is_ascii_alphanumeric() || c == '-';
    let is_name = |c: char| is_owner(c) || matches!(c, '.' | '_');
    let is_one = !owner.is_empty() && !owner.starts_with('-') && owner.chars().all(is_owner);
    let is_it = is_one && !matches!(name, "" | "." | "..") && name.chars().all(is_name);
    is_it.then(|| text.to_owned())
}

// -- what each of them says ----------------------------------------------------

/// One of Antigravity's marketplace files. Each plugin in it is a zip on the same server, named with its SHA-256. The ones it bundles (Gmail,
/// Google Docs…) share a sign-in and programs that only Antigravity has: they are left out.
pub fn antigravity(said: &Value) -> Vec<Listing> {
    let bundles = said.pointer("/extensions/com.google.antigravity/bundles");
    let bundles = bundles.and_then(Value::as_array).into_iter().flatten();
    let members = bundles
        .filter_map(|bundle| bundle.get("members")?.as_array())
        .flatten();
    let bundled: HashSet<&str> = members.filter_map(Value::as_str).collect();
    let of = |plugin: &Map<String, Value>| {
        if bundled.contains(plugin.get("name")?.as_str()?) {
            return None;
        }
        let place = plugin.get("source")?.as_object()?;
        let archive = word(place.get("url"))?;
        let is_there = place.get("type")?.as_str()? == "archive"
            && archive.starts_with(ANTIGRAVITY)
            && !archive.contains("/..");
        let source = Source {
            version: word(place.get("sha256")).map(|sum| sum.to_ascii_lowercase()),
            archive: Some(archive),
            ..Source::default()
        };
        if !is_there || !source.is_fixed() {
            return None;
        }
        // (Few say what kind they are; most have words for it.)
        let kinds = [plugin.get("category"), plugin.get("keywords")]
            .into_iter()
            .flatten();
        let kinds = kinds.flat_map(|value| match value {
            Value::Array(all) => all.iter().filter_map(Value::as_str).collect(),
            value => value.as_str().into_iter().collect::<Vec<_>>(),
        });
        let mut kinds = kinds.filter_map(kind);
        let market = Market(Market::ANTIGRAVITY.into());
        let mut found = listing(plugin, market, source)?;
        found.kind = kinds.next();
        // (Each has a manifest of its own: what is said here is for people.)
        found.offers[0].manifest = None;
        found.logo = word(plugin.get("logo")).filter(|logo| is_web(logo));
        Some(found)
    };
    plugins(said).filter_map(of).collect()
}

/// A marketplace file, as Claude Code and Codex write them ([`FILES`]), of the repository `repo`. `version`: the commit, branch or tag of it
/// that the file is from.
pub fn file(said: &Value, market: &Market, repo: &str, version: Option<&str>) -> Vec<Listing> {
    let base = said.pointer("/metadata/pluginRoot").and_then(Value::as_str);
    let of = |plugin: &Map<String, Value>| {
        // (Codex's word for one that nobody can add now.)
        let policy = plugin
            .get("policy")
            .and_then(|policy| policy.get("installation"));
        if policy.is_some_and(|policy| policy == "NOT_AVAILABLE") {
            return None;
        }
        let source = source(plugin.get("source")?, Some((repo, version)), base)?;
        listing(plugin, market.clone(), source)
    };
    plugins(said).filter_map(of).collect()
}

/// `claude plugin list --available --json`: how often each was installed, the wider directory, and marketplaces the person added to Claude
/// Code themselves. With it, as `marketplaces`, what `claude plugin marketplace list --json` says: where Claude Code keeps its copies of them.
/// `read`: the file at a path. Of a marketplace that is a repository on GitHub that file says more than the list does: which of the
/// repository's skills are whose, and the plugins that Claude Code has already, which its list leaves out. (`Null`: it is there, and can't be
/// read. What Claude Code would run of it nobody can say then, so its plugins aren't offered.)
pub fn claude_list(said: &Value, read: &dyn Fn(&Path) -> Option<Value>) -> Vec<Listing> {
    let all = |name: &str| {
        let all = said.get(name).and_then(Value::as_array);
        all.into_iter().flatten()
    };
    let mut own: BTreeMap<String, Vec<Listing>> = BTreeMap::new();
    // (Of all of them, wherever they are from.)
    let mut entries: HashMap<(String, String), Option<String>> = HashMap::new();
    let mut unreadable: HashSet<String> = HashSet::new();
    for known in all("marketplaces").take(MAX_KNOWN) {
        let Some(name) = word(known.get("name")) else {
            continue;
        };
        let copy = word(known.get("installLocation")).or_else(|| word(known.get("path")));
        let copy = copy.and_then(|copy| claude_copy(Path::new(&copy), read));
        let Some(said) = copy else { continue };
        if said.is_null() {
            unreadable.insert(name);
            continue;
        }
        for plugin in plugins(&said) {
            if let Some(slug) = word(plugin.get("name")) {
                entries.insert((name.clone(), slug), manifest_of(plugin));
            }
        }
        let kind = known.get("source").and_then(Value::as_str);
        let is_repo = matches!(kind, Some("github" | "git")) && !CLAUDES.contains(&&*name);
        let at = word(known.get("repo")).or_else(|| word(known.get("url")));
        let Some(repo) = at.filter(|_| is_repo).and_then(|at| repo(&at)) else {
            continue;
        };
        let Some(version) = version_of(known.get("ref")) else {
            continue;
        };
        let market = Market::own("claude", &line(&name, 60));
        let list = file(&said, &market, &repo, version.as_deref());
        if !list.is_empty() {
            own.insert(name, list);
        }
    }
    let of = |plugin: &Map<String, Value>| {
        let name = plugin.get("marketplaceName").and_then(Value::as_str)?;
        if own.contains_key(name) || unreadable.contains(name) {
            return None;
        }
        let (market, repo) = match name {
            OFFICIAL => (Market(Market::CLAUDE.into()), Some((CLAUDE_REPO, None))),
            DIRECTORY => (Market(Market::DIRECTORY.into()), None),
            name => (Market::own("claude", &line(name, 60)), None),
        };
        let mut found = listing(plugin, market, source(plugin.get("source")?, repo, None)?)?;
        let slug = word(plugin.get("name"))?;
        if let Some(manifest) = entries.get(&(name.to_owned(), slug)) {
            found.offers[0].manifest = manifest.clone();
        }
        Some(found)
    };
    let listed = all("available").take(MAX_LISTED);
    let listed = listed.filter_map(Value::as_object).filter_map(of);
    let mut listed: Vec<Listing> = listed.collect();
    listed.extend(own.into_values().flatten());
    listed
}

/// The names Claude Code has for its own marketplaces.
const OFFICIAL: &str = "claude-plugins-official";
const DIRECTORY: &str = "anthropic-plugin-directory";
const CLAUDES: [&str; 2] = [OFFICIAL, DIRECTORY];
const MAX_KNOWN: usize = 200;

/// The marketplace file in the copy that Claude Code keeps at `copy`. (One that is only a file on the web is kept as that file.)
fn claude_copy(copy: &Path, read: &dyn Fn(&Path) -> Option<Value>) -> Option<Value> {
    read(&copy.join(FILES[0])).or_else(|| read(copy))
}

/// What Claude Code's own copy of the marketplace says is in the plugin it has in `folder`: "plugins/cache/<marketplace>/<plugin>/<version>".
/// `None`: it says nothing of it. Refused: it is there, and can't be read as Claude Code reads it.
pub fn claude_entry(folder: &Path) -> Result<Option<Option<String>>, Refusal> {
    // (Claude Code has other characters than these as "-" in its folders' names.)
    let plain = |name: &str| -> String {
        let is_plain = |c: char| c.is_ascii_alphanumeric() || c == '_';
        name.chars()
            .map(|c| if is_plain(c) { c } else { '-' })
            .collect()
    };
    let name = |folder: Option<&Path>| Some(plain(folder?.file_name()?.to_str()?));
    let plugin = folder.parent();
    let market = plugin.and_then(Path::parent);
    let cache = market.and_then(Path::parent);
    let cache = cache.filter(|cache| cache.file_name().is_some_and(|name| name == "cache"));
    let (Some(slug), Some(named), Some(cache)) = (name(plugin), name(market), cache) else {
        return Ok(None);
    };
    let known = read_file(&cache.with_file_name("known_marketplaces.json"));
    if known.as_ref().is_some_and(Value::is_null) {
        return no(UNREADABLE);
    }
    let known = known.as_ref().and_then(Value::as_object);
    let known = known.into_iter().flatten();
    let copies = known.filter(|(name, _)| plain(name) == named);
    let mut copies: Vec<_> = copies
        .filter_map(|(_, known)| word(known.get("installLocation")).map(PathBuf::from))
        .collect();
    if copies.is_empty() {
        let own = market.and_then(Path::file_name).unwrap_or_default();
        copies.push(cache.with_file_name("marketplaces").join(own));
    }
    let mut found = Vec::new();
    for copy in copies {
        let said = claude_copy(&copy, &read_file);
        if said.as_ref().is_some_and(Value::is_null) {
            return no(UNREADABLE);
        }
        let is_it = |plugin: &&Map<String, Value>| {
            word(plugin.get("name")).is_some_and(|name| plain(&name) == slug)
        };
        let said = said.unwrap_or_default();
        found.extend(plugins(&said).filter(is_it).map(manifest_of));
    }
    found.dedup();
    match found.len() {
        0 | 1 => Ok(found.pop()),
        // (Which of them it is can't be told.)
        _ => no(UNREADABLE),
    }
}

const UNREADABLE: &str = "Aere can’t read what its marketplace says is in it.";

fn no<T>(why: &str) -> Result<T, Refusal> {
    Err(Refusal(why.into()))
}

/// A marketplace's file on this computer. `Null`: it is there, and can't be read.
pub fn read_file(file: &Path) -> Option<Value> {
    use std::io::Read as _;
    const MOST: u64 = 20 << 20;
    // (Opening a pipe would wait for ever.)
    let about = file.metadata().ok().filter(std::fs::Metadata::is_file)?;
    let read = || {
        let mut text = Vec::new();
        let file = std::fs::File::open(file).ok()?;
        file.take(MOST).read_to_end(&mut text).ok()?;
        serde_json::from_slice(&text).ok()
    };
    Some(read().filter(|_| about.len() <= MOST).unwrap_or_default())
}

fn codex_manifest(source: &Source) -> Option<String> {
    let is_it = source.is_newest_of_openai() && !source.path.is_empty();
    is_it.then(|| format!("{}/.codex-plugin/plugin.json", source.path))
}

/// The manifests to read for [`codex_public`], by their path in the repository.
pub fn codex_manifests(said: &Value) -> Vec<String> {
    let all = file(said, &Market(Market::CODEX.into()), CODEX_REPO, None);
    let mut seen = HashSet::new();
    let paths = all
        .iter()
        .filter_map(|plugin| codex_manifest(&plugin.offers[0].source));
    paths.filter(|path| seen.insert(path.clone())).collect()
}

/// OpenAI's marketplace file, with what each plugin's manifest says of it. One that has none here is as it was in `older`.
pub fn codex_public(
    said: &Value,
    manifests: &HashMap<String, Value>,
    older: &[Listing],
) -> Vec<Listing> {
    let of = |plugin: Listing| {
        let mut offer = plugin.offers[0].clone();
        let Some(path) = codex_manifest(&offer.source) else {
            return plugin;
        };
        let Some(manifest) = manifests.get(&path).and_then(Value::as_object) else {
            let is_it =
                |old: &&Listing| old.id == plugin.id && old.offers[0].source == offer.source;
            return older.iter().find(is_it).cloned().unwrap_or(plugin);
        };
        offer.version = word(manifest.get("version"));
        let look = manifest.get("interface").and_then(Value::as_object);
        let in_look = |name: &str| word(look?.get(name));
        let logo = in_look("logo").or_else(|| in_look("composerIcon"));
        let logo = logo.and_then(|logo| {
            let way = format!("{}/{logo}", offer.source.path);
            let logo = raw(CODEX_REPO, &parts(&way).ok()?.join("/"));
            is_web(&logo).then_some(logo)
        });
        let author = manifest.get("author").and_then(|author| author.get("name"));
        let description = in_look("shortDescription").or_else(|| in_look("longDescription"));
        let made = made(Said {
            slug: &plugin.id,
            name: in_look("displayName").or_else(|| Some(plugin.name.clone())),
            description: description.or_else(|| word(manifest.get("description"))),
            maker: in_look("developerName").or_else(|| word(author)),
            category: in_look("category"),
            homepage: in_look("websiteURL").or_else(|| word(manifest.get("homepage"))),
            logo,
            offer,
        });
        let Some(mut made) = made else {
            return plugin;
        };
        made.kind = made.kind.or(plugin.kind);
        made
    };
    let all = file(said, &Market(Market::CODEX.into()), CODEX_REPO, None);
    all.into_iter().map(of).collect()
}

/// The answer to Codex's `plugin/list`: the marketplaces the person added to Codex. OpenAI's own is read by [`codex_public`], and a plugin
/// Codex keeps on its server has no files to give another agent.
pub fn codex_list(said: &Value) -> Vec<Listing> {
    let mut found = Vec::new();
    for market in said
        .get("marketplaces")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let name = market
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if name.starts_with("openai") {
            continue;
        }
        let from = Market::own("codex", &line(name, 60));
        let of = |plugin: &Map<String, Value>| {
            if plugin
                .get("installPolicy")
                .is_some_and(|policy| policy == "NOT_AVAILABLE")
            {
                return None;
            }
            let place = plugin.get("source")?.as_object()?;
            let path = place.get("path").and_then(Value::as_str);
            let source = match place.get("type")?.as_str()? {
                "local" => Source {
                    path: path
                        .filter(|path| std::path::Path::new(path).is_absolute())?
                        .to_owned(),
                    ..Source::default()
                },
                "git" => Source {
                    repo: Some(repo(place.get("url")?.as_str()?)?),
                    version: version_of(place.get("sha").or_else(|| place.get("refName")))?,
                    path: parts(path.unwrap_or_default()).ok()?.join("/"),
                    archive: None,
                },
                _ => return None,
            };
            let look = plugin.get("interface").and_then(Value::as_object);
            let in_look = |name: &str| word(look?.get(name));
            let logo = in_look("logo").or_else(|| in_look("composerIcon"));
            made(Said {
                slug: plugin.get("name")?.as_str()?,
                name: in_look("displayName"),
                description: in_look("shortDescription").or_else(|| in_look("longDescription")),
                maker: in_look("developerName"),
                category: in_look("category"),
                homepage: in_look("websiteUrl"),
                logo: logo.filter(|logo| std::path::Path::new(logo).is_absolute()),
                offer: Offer {
                    market: from.clone(),
                    source,
                    version: word(plugin.get("localVersion"))
                        .or_else(|| word(plugin.get("version"))),
                    manifest: None,
                    slug: word(plugin.get("name")),
                },
            })
        };
        found.extend(plugins(market).filter_map(of));
    }
    found
}

fn plugins(said: &Value) -> impl Iterator<Item = &Map<String, Value>> {
    let all = said
        .get("plugins")
        .and_then(Value::as_array)
        .into_iter()
        .flatten();
    all.take(MAX_LISTED).filter_map(Value::as_object)
}

/// Text that isn't only blanks.
fn word(value: Option<&Value>) -> Option<String> {
    let word = value?.as_str()?.trim();
    (!word.is_empty()).then(|| word.to_owned())
}

/// A commit, a branch or a tag, as it can stand in an address. `Some(None)`: it says none.
fn version_of(value: Option<&Value>) -> Option<Option<String>> {
    let Some(version) = word(value) else {
        return Some(None);
    };
    let is_one = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | '+');
    let is_it = version.len() <= 200 && !version.contains("..") && version.chars().all(is_one);
    is_it.then_some(Some(version))
}

/// What a marketplace says is in a plugin beside what is in its own files, as a manifest would. `None`: nothing.
fn manifest_of(plugin: &Map<String, Value>) -> Option<String> {
    /// What a marketplace says of a plugin that isn't what a manifest says.
    const OF_A_MARKET: [&str; 12] = [
        "source",
        "strict",
        "category",
        "tags",
        "installCount",
        "policy",
        "interface",
        "logo",
        "icon",
        "pluginId",
        "marketplaceName",
        "relevance",
    ];
    const WORDS: [&str; 8] = [
        "name",
        "displayName",
        "description",
        "version",
        "author",
        "homepage",
        "repository",
        "license",
    ];
    let is_part = |name: &str| !OF_A_MARKET.contains(&name) && name != "keywords";
    let has_parts = plugin
        .keys()
        .any(|name| is_part(name) && !WORDS.contains(&&**name));
    let is_whole = plugin.get("strict").is_some_and(|strict| strict == false) || has_parts;
    is_whole.then(|| {
        let parts = plugin.iter().filter(|(name, _)| is_part(name));
        let parts = parts.map(|(name, value)| (name.clone(), value.clone()));
        let mut parts: Map<String, Value> = parts.collect();
        if !is_whole_market(plugin.get("source"))
            && let Some(Value::Array(skills)) = parts.get_mut("skills")
        {
            skills.insert(0, "./skills".into());
        }
        Value::Object(parts).to_string()
    })
}

/// Whether a plugin's folder is the whole marketplace, where others have theirs too. Only then are the skills that are named for it all it
/// has: elsewhere the agents take what is in "skills" as well.
fn is_whole_market(source: Option<&Value>) -> bool {
    let path = source.and_then(|source| match source {
        Value::Object(place) if place.get("source").is_some_and(|kind| kind == "local") => {
            place.get("path")?.as_str()
        }
        source => source.as_str(),
    });
    path.is_some_and(|path| parts(path).is_ok_and(|parts| parts.is_empty()))
}

fn listing(plugin: &Map<String, Value>, market: Market, source: Source) -> Option<Listing> {
    let author = plugin.get("author");
    let manifest = manifest_of(plugin);
    let mut made = made(Said {
        slug: &word(plugin.get("name"))?,
        name: word(plugin.get("displayName")),
        description: word(plugin.get("description")),
        maker: word(author.and_then(|author| author.get("name"))).or_else(|| word(author)),
        category: word(plugin.get("category")),
        homepage: word(plugin.get("homepage")),
        logo: None,
        offer: Offer {
            market,
            source,
            version: word(plugin.get("version")),
            manifest,
            slug: word(plugin.get("name")),
        },
    })?;
    made.installs = plugin
        .get("installCount")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    Some(made)
}

/// `own`: the repository its marketplace is in, and at which commit, branch or tag.
fn source(value: &Value, own: Option<(&str, Option<&str>)>, base: Option<&str>) -> Option<Source> {
    let in_own = |path: &str| {
        let (repo, version) = own?;
        // (The folder a marketplace names for its plugins is for bare names: "./plugins/x" is whole already.)
        let base = base.filter(|_| !path.starts_with('.')).unwrap_or(".");
        let path = parts(&format!("{base}/{path}")).ok()?.join("/");
        Some(Source {
            repo: Some(repo.to_owned()),
            version: version.map(str::to_owned),
            path,
            ..Source::default()
        })
    };
    if let Some(path) = value.as_str() {
        return in_own(path);
    }
    let place = value.as_object()?;
    match place.get("source").and_then(Value::as_str) {
        Some("npm" | "pip" | "command") => return None,
        Some("local") => return in_own(place.get("path")?.as_str()?),
        _ => {}
    }
    let at = word(place.get("repo")).or_else(|| word(place.get("url")))?;
    let path = word(place.get("path")).unwrap_or_default();
    Some(Source {
        repo: Some(repo(&at)?),
        version: version_of(
            place
                .get("sha")
                .filter(|sha| !sha.is_null())
                .or_else(|| place.get("ref")),
        )?,
        path: parts(&path).ok()?.join("/"),
        archive: None,
    })
}

struct Said<'a> {
    slug: &'a str,
    name: Option<String>,
    description: Option<String>,
    maker: Option<String>,
    category: Option<String>,
    homepage: Option<String>,
    logo: Option<String>,
    offer: Offer,
}

fn made(said: Said<'_>) -> Option<Listing> {
    let id = aere_kit::dashed_name(said.slug)?;
    if id == "aere" || id.starts_with("aere-") {
        return None;
    }
    let homepage = said.homepage.and_then(|page| Url::parse(&page).ok());
    let homepage = homepage.filter(|page| matches!(page.scheme(), "http" | "https"));
    Some(Listing {
        name: line(&said.name.unwrap_or_else(|| title(said.slug)), 60),
        description: line(&said.description.unwrap_or_default(), 600),
        maker: said
            .maker
            // (It stands before what is said of where it is from, and mustn't look like more of that.)
            .map(|maker| line(&maker.replace('·', " "), 30))
            .filter(|maker| !maker.is_empty()),
        kind: said.category.as_deref().and_then(kind),
        homepage: homepage.map(String::from),
        installs: 0,
        logo: said.logo,
        offers: vec![said.offer],
        words: BTreeMap::new(),
        id,
    })
}

/// "frontend-design" as "Frontend Design".
pub fn title(slug: &str) -> String {
    const SHORT: [&str; 17] = [
        "ai", "api", "aws", "ci", "cli", "css", "db", "gcp", "ios", "lsp", "mcp", "pr", "sdk",
        "seo", "sql", "ui", "ux",
    ];
    let words = slug.split(['-', '_', ' ']).filter(|word| !word.is_empty());
    let words = words.map(|word| {
        if SHORT.contains(&word.to_lowercase().as_str()) {
            return word.to_uppercase();
        }
        let mut letters = word.chars();
        let first = letters.next().into_iter().flat_map(char::to_uppercase);
        first.chain(letters).collect()
    });
    words.collect::<Vec<_>>().join(" ")
}

/// Their categories, in five words.
fn kind(category: &str) -> Option<Kind> {
    const WORDS: [(Kind, &[&str]); 5] = [
        (Kind::Design, &["design", "creativ", "media"]),
        (
            Kind::Data,
            &["data", "analytic", "financ", "research", "scien"],
        ),
        (
            Kind::Writing,
            &[
                "writ",
                "content",
                "education",
                "learn",
                "docs",
                "documentation",
            ],
        ),
        (
            Kind::Coding,
            &[
                "develop",
                "deploy",
                "code",
                "coding",
                "test",
                "secur",
                "monitor",
                "migration",
                "engineer",
            ],
        ),
        (
            Kind::Work,
            &[
                "productiv",
                "communicat",
                "business",
                "sales",
                "market",
                "project",
                "support",
                "operation",
                "automation",
                "location",
            ],
        ),
    ];
    let category = category.to_lowercase();
    let is_it = |(_, words): &&(Kind, &[&str])| words.iter().any(|word| category.contains(word));
    WORDS.iter().find(is_it).map(|(kind, _)| *kind)
}

// -- one list --------------------------------------------------------------------

/// All of them as one: what the agents' own, chosen lists call the same is one card. In the wider directory, and in a marketplace a person
/// added, anyone can call theirs "notion". So one from there joins a card only when its files are in the same repository; else it is a card
/// of its own, with its repository in its id whatever the order of the lists.
pub fn merged<'a>(lists: impl IntoIterator<Item = &'a [Listing]>) -> Vec<Listing> {
    let mut all: Vec<&Listing> = lists.into_iter().flatten().collect();
    all.sort_by_key(|listing| listing.offers[0].market.order());
    let mut cards: Vec<Listing> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    for listing in all {
        let offer = &listing.offers[0];
        let (slug, is_chosen) = (&listing.id, offer.market.is_chosen());
        let place = offer
            .source
            .repo
            .as_ref()
            .unwrap_or(&offer.market.0)
            .to_lowercase();
        // Its name; its name and repository; and, for two that one repository calls alike, where in it.
        let ids = [
            slug.clone(),
            format!("{slug}@{place}"),
            format!("{slug}@{place}/{}", offer.source.path),
        ];
        for (ix, id) in ids.into_iter().enumerate() {
            let Some(card) = at.get(&id).map(|at| &mut cards[*at]) else {
                if ix == 0 && !is_chosen {
                    continue;
                }
                at.insert(id.clone(), cards.len());
                cards.push(Listing {
                    id,
                    ..listing.clone()
                });
                break;
            };
            let is_same = match card.offers.iter().find(|own| own.market == offer.market) {
                Some(own) => own.source.is_same_place(&offer.source),
                None => {
                    let repo =
                        |source: &Source| source.repo.as_ref().map(|repo| repo.to_lowercase());
                    let is_there = |own: &Offer| repo(&own.source) == repo(&offer.source);
                    ix == 0 && is_chosen
                        || offer.source.repo.is_some() && card.offers.iter().any(is_there)
                }
            };
            if is_same {
                join(card, listing);
                break;
            }
        }
    }
    cards
}

fn join(card: &mut Listing, other: &Listing) {
    let offer = &other.offers[0];
    match card
        .offers
        .iter_mut()
        .find(|own| own.market == offer.market)
    {
        // The same marketplace read twice (its file, and what Claude Code says of it): the one that names a commit.
        // (Of two commits the words of one say nothing about the files of the other.)
        Some(own)
            if own.source.is_fixed()
                && offer.source.is_fixed()
                && own.source.version != offer.source.version => {}
        Some(own) => {
            if offer.source.is_fixed() && !own.source.is_fixed() {
                own.source = offer.source.clone();
            }
            own.version = own.version.take().or_else(|| offer.version.clone());
            own.manifest = own.manifest.take().or_else(|| offer.manifest.clone());
        }
        None => {
            card.offers.push(offer.clone());
            let is_other = !other.description.is_empty() && other.description != card.description;
            if is_other && !card.description.is_empty() {
                let market = offer.market.0.clone();
                card.words.insert(market, other.description.clone());
            }
        }
    }
    // Codex's catalog has names and words for people; the others' are often for the agent.
    if offer.market.0 == Market::CODEX && card.name == title(&card.id) {
        card.name = other.name.clone();
    }
    if card.description.is_empty() {
        card.description = other.description.clone();
    }
    card.maker = card.maker.take().or_else(|| other.maker.clone());
    card.kind = card.kind.or(other.kind);
    card.homepage = card.homepage.take().or_else(|| other.homepage.clone());
    card.logo = card.logo.take().or_else(|| other.logo.clone());
    card.installs = card.installs.max(other.installs);
}

/// Every marketplace something came from, in their order.
pub fn markets(cards: &[Listing]) -> Vec<Market> {
    let all = cards
        .iter()
        .flat_map(|card| &card.offers)
        .map(|offer| &offer.market);
    let all: BTreeMap<_, _> = all
        .map(|market| ((market.order(), market.name()), market))
        .collect();
    all.into_values().cloned().collect()
}

// -- finding one -------------------------------------------------------------------

/// The cards to show, the likeliest first. Something typed looks through all of them, whatever `of` is. `None`: the popular ones.
pub fn found<'a>(
    cards: &'a [Listing],
    typed: &str,
    of: Option<Kind>,
    market: Option<&Market>,
) -> Vec<&'a Listing> {
    let cards = cards
        .iter()
        .filter(|card| market.is_none_or(|market| card.is_in(market)));
    let typed = folded(typed);
    let words: Vec<&str> = typed.split_whitespace().collect();
    let phrase = words.join(" ");
    let has_all = |text: &str| words.iter().all(|word| text.contains(word));
    let rank = |card: &Listing| {
        if words.is_empty() {
            let is_shown = match of {
                // (Thousands nobody picked or counted: they are found by typing, or by picking that marketplace.)
                None => {
                    market.is_some()
                        || card
                            .offers
                            .iter()
                            .any(|offer| offer.market.0 != Market::DIRECTORY)
                }
                Some(kind) => card.kind == Some(kind),
            };
            return is_shown.then_some(0);
        }
        let name = folded(&card.name);
        let named = format!("{name} {}", card.id);
        let maker = folded(card.maker.as_deref().unwrap_or_default());
        if !has_all(&format!("{named} {maker} {}", folded(&card.description))) {
            return None;
        }
        Some(match () {
            () if name == phrase => 0,
            () if name.starts_with(&phrase) => 1,
            () if has_all(&named) => 2,
            () => 3,
        })
    };
    let mut found: Vec<_> = cards.filter_map(|card| Some((rank(card)?, card))).collect();
    found.sort_by(|(a, x), (b, y)| {
        let by = |rank, card: &Listing| (rank, std::cmp::Reverse(weight(card)));
        by(*a, x).cmp(&by(*b, y)).then_with(|| x.name.cmp(&y.name))
    });
    found.into_iter().map(|(_, card)| card).collect()
}

/// In small letters, without the marks above and below them.
fn folded(text: &str) -> String {
    use unicode_normalization::UnicodeNormalization as _;
    let letters = text
        .nfd()
        .filter(|c| !unicode_normalization::char::is_combining_mark(*c));
    letters.flat_map(char::to_lowercase).collect()
}

/// Only Claude Code counts installs; being in several marketplaces, or in a picked one, speaks for a plugin too.
fn weight(card: &Listing) -> u64 {
    let of = |name: &str| card.offers.iter().any(|offer| offer.market.0 == name);
    let picked = card
        .offers
        .iter()
        .filter(|offer| offer.market.0 != Market::DIRECTORY);
    card.installs + picked.count() as u64 * 30_000 + if of(Market::CODEX) { 20_000 } else { 0 }
}
