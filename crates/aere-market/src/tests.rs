use crate::archive::{untar, unzip};
use crate::catalog::{self, CODEX_FILE, claude_list, codex_list, file, found, merged, raw, repo};
use crate::look::{address, complete};
use crate::markets::Times;
use crate::web::{Patience, get};
use crate::*;
use aere_kit::{
    CODEX_REPO, Contents, Files, Hook, MAX_PLUGIN_BYTES, MAX_PLUGIN_FILES, Market, Offer, Plugin,
    PluginServer, PluginSkill, Refusal, Source, When, too_big,
};
use aere_servers::Recipe;
use flate2::Compression;
use flate2::write::GzEncoder;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::collections::HashMap;
use std::io::{Cursor, Write};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tar::EntryType;
use zip::write::SimpleFileOptions;

const COMMIT: &str = "a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1";
const LATER: &str = "b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2";
const SKILL: &str = "---\nname: release-notes\ndescription: Writes release notes\n---\nBe brief";

fn market(name: &str) -> Market {
    Market(name.into())
}

fn at(repo: &str, path: &str) -> Source {
    Source {
        repo: Some(repo.into()),
        path: path.into(),
        ..Source::default()
    }
}

fn offer(name: &str, source: Source) -> Offer {
    Offer {
        market: market(name),
        source,
        version: None,
        manifest: None,
        slug: None,
    }
}

fn card(id: &str, offers: Vec<Offer>) -> Listing {
    Listing {
        id: id.into(),
        name: catalog::title(id),
        description: String::new(),
        maker: None,
        kind: None,
        homepage: None,
        installs: 0,
        logo: None,
        offers,
        words: Default::default(),
    }
}

fn ids(cards: &[Listing]) -> Vec<&str> {
    cards.iter().map(|card| card.id.as_str()).collect()
}

fn markets_of(card: &Listing) -> Vec<&str> {
    card.offers
        .iter()
        .map(|offer| offer.market.0.as_str())
        .collect()
}

fn never() -> bool {
    false
}

// -- a stand-in for the web ------------------------------------------------------------

type Answer = Result<Vec<u8>, Failure>;

/// Answers what it was told to, and remembers what it was asked.
#[derive(Default)]
struct Shelf {
    answers: Mutex<HashMap<String, Answer>>,
    asked: Mutex<Vec<String>>,
}

impl Shelf {
    fn put(&self, address: impl Into<String>, answer: Answer) {
        self.answers.lock().unwrap().insert(address.into(), answer);
    }

    fn put_json(&self, address: impl Into<String>, answer: &Value) {
        self.put(address, Ok(answer.to_string().into_bytes()));
    }

    /// What was asked for since the last time, in order of the alphabet.
    fn asked(&self) -> Vec<String> {
        let mut asked = std::mem::take(&mut *self.asked.lock().unwrap());
        asked.sort();
        asked
    }
}

impl Web for Shelf {
    fn get(
        &self,
        address: &str,
        limit: u64,
        into: &mut dyn Write,
        is_stopped: &dyn Fn() -> bool,
    ) -> Result<(), Failure> {
        self.asked.lock().unwrap().push(address.into());
        if is_stopped() {
            return Err(Failure::Stopped);
        }
        let answers = self.answers.lock().unwrap();
        let bytes = answers.get(address).cloned();
        let bytes = bytes.unwrap_or(Err(Failure::NotThere))?;
        if bytes.len() as u64 > limit {
            return Err(Failure::TooBig);
        }
        into.write_all(&bytes).map_err(|_| Failure::Unreachable)
    }
}

// -- what each marketplace says ----------------------------------------------------------

#[test]
fn a_marketplace_file_is_read() {
    let said = json!({"name": "m", "metadata": {"pluginRoot": "./plugins"}, "plugins": [
        {"name": "in-repo", "source": "in-repo", "description": "One\n two", "category": "design", "author": {"name": "Acme"}},
        {"name": "elsewhere", "displayName": "Else Where",
         "source": {"source": "git-subdir", "url": "https://github.com/acme/tools.git", "path": "a/b", "ref": "main", "sha": COMMIT}},
        {"name": "hub", "source": {"source": "github", "repo": "acme/hub", "ref": "v2"}, "homepage": "javascript:alert(1)"},
        {"name": "whole", "source": "./plugins/whole"},
        {"name": "npm", "source": {"source": "npm", "package": "x"}},
        {"name": "out", "source": "../../etc"},
        {"name": "gitlab", "source": {"source": "url", "url": "https://gitlab.com/a/b.git"}},
        {"name": "branch", "source": {"source": "github", "repo": "acme/hub", "ref": "../../x"}},
        {"name": "aere", "source": "./x"},
        "nonsense"
    ]});
    let list = file(&said, &market("claude"), "acme/market", None);
    assert_eq!(ids(&list), ["in-repo", "elsewhere", "hub", "whole"]);
    assert_eq!(
        list[0].offers[0].source,
        at("acme/market", "plugins/in-repo")
    );
    assert_eq!(list[0].description, "One two");
    assert_eq!(list[0].kind, Some(Kind::Design));
    assert_eq!(list[0].maker.as_deref(), Some("Acme"));
    assert_eq!(list[1].name, "Else Where");
    let fixed = Source {
        version: Some(COMMIT.into()),
        ..at("acme/tools", "a/b")
    };
    assert_eq!(list[1].offers[0].source, fixed);
    assert_eq!(list[2].offers[0].source.version.as_deref(), Some("v2"));
    assert_eq!(list[2].homepage, None, "only a web page can be opened");
    let whole = &list[3].offers[0].source;
    assert_eq!(*whole, at("acme/market", "plugins/whole"));
    let of_v2 = file(&said, &market("claude"), "acme/market", Some("v2"));
    let versions = of_v2
        .iter()
        .map(|one| one.offers[0].source.version.as_deref());
    let versions: Vec<_> = versions.collect();
    assert_eq!(versions, [Some("v2"), Some(COMMIT), Some("v2"), Some("v2")]);
    assert_eq!(file(&json!("nonsense"), &market("claude"), "a/b", None), []);
}

#[test]
fn a_repositorys_address_is_read() {
    for address in [
        "https://github.com/a/b.git",
        "git@github.com:a/b.git",
        "a/b",
        "https://github.com/a/b/",
        "HTTPS://WWW.GitHub.com/a/b",
    ] {
        assert_eq!(repo(address).as_deref(), Some("a/b"), "{address}");
    }
    assert_eq!(
        repo("git+https://github.com/a/b.c").as_deref(),
        Some("a/b.c")
    );
    for address in [
        "https://gitlab.com/a/b",
        "https://github.com.evil.com/a/b",
        "a",
        "a/b/c",
        "a/..",
        "https://github.com/a/b?x=1",
        "file:///a/b",
        "../b",
        "",
        "ä/b",
    ] {
        assert_eq!(repo(address), None, "{address}");
    }
}

#[test]
fn codex_says_what_the_person_added_to_it() {
    let here = if cfg!(windows) { "C:\\x" } else { "/x" };
    let said = json!({"marketplaces": [
        {"name": "openai-curated", "plugins": [{"name": "copy", "source": {"type": "local", "path": format!("{here}/copy")}}]},
        {"name": "mine", "plugins": [
            {"name": "game-studio", "localVersion": "0.1.2", "source": {"type": "local", "path": format!("{here}/game-studio")},
             "interface": {"displayName": "Game Studio", "shortDescription": "Make games", "category": "Developer Tools", "logo": format!("{here}/logo.png")}},
            {"name": "remote", "source": {"type": "remote"}},
            {"name": "relative", "source": {"type": "local", "path": "x"}},
            {"name": "off", "source": {"type": "local", "path": format!("{here}/off")}, "installPolicy": "NOT_AVAILABLE"},
            {"name": "own", "source": {"type": "git", "url": "https://github.com/me/own", "sha": COMMIT}}]}]});
    let list = codex_list(&said);
    assert_eq!(ids(&list), ["game-studio", "own"]);
    assert_eq!(list[0].name, "Game Studio");
    assert_eq!(list[0].kind, Some(Kind::Coding));
    assert_eq!(list[0].logo, Some(format!("{here}/logo.png")));
    assert_eq!(list[0].offers[0].market, Market::own("codex", "mine"));
    assert_eq!(list[0].offers[0].version.as_deref(), Some("0.1.2"));
    assert_eq!(list[0].offers[0].source.repo, None);
    assert_eq!(codex_list(&json!({})), []);
}

#[test]
fn antigravitys_list_is_read() {
    let sum = "ab".repeat(32);
    let entry = |name: &str, more: Value| {
        let url = format!("https://www.gstatic.com/antigravity/plugins/{name}/{name}.zip?v=ab");
        let mut entry =
            json!({"name": name, "source": {"type": "archive", "url": url, "sha256": sum}});
        for (key, value) in more.as_object().unwrap() {
            entry[key] = value.clone();
        }
        entry
    };
    let place = |url: &str| json!({"source": {"type": "archive", "url": url, "sha256": sum}});
    let said = json!({"plugins": [
        entry("acme-notes", json!({"displayName": "Acme Notes", "version": "1.2", "category": ["Cloud", "Design"], "skills": ["a"],
                                   "logo": "https://www.gstatic.com/antigravity/plugins/acme-notes/logo.svg"})),
        entry("words", json!({"logo": "https://x.y/l.svg", "keywords": ["acme", "analytics"]})),
        entry("elsewhere", place("https://example.com/antigravity/a.zip")),
        entry("above", place("https://www.gstatic.com/antigravity/../a.zip")),
        entry("unnamed", json!({"source": {"type": "archive", "url": "https://www.gstatic.com/antigravity/a.zip", "sha256": "12"}})),
        {"name": "other", "source": {"source": "github", "repo": "a/b"}},
        entry("mail", json!({}))],
        "extensions": {"com.google.antigravity": {"bundles": [{"name": "suite", "members": ["mail"]}]}}});
    let found = catalog::antigravity(&said);
    assert_eq!(
        ids(&found),
        ["acme-notes", "words"],
        "only a zip of its own server, by its sum, and none that Antigravity signs in to itself"
    );
    assert_eq!(found[0].kind, Some(Kind::Design));
    assert!(found[0].logo.is_some());
    assert_eq!(found[1].logo, None, "only from its own server");
    assert_eq!(found[1].kind, Some(Kind::Data));
    let offer = &found[0].offers[0];
    assert!(offer.source.is_fixed() && offer.source.page().is_none());
    assert_eq!(offer.version.as_deref(), Some("1.2"));
    assert_eq!(offer.manifest, None);
}

#[test]
fn a_picture_is_only_from_where_it_should_be() {
    let is_web = pictures::is_web;
    assert!(is_web(&raw(
        CODEX_REPO,
        "plugins/linear/assets/my logo.png"
    )));
    assert!(is_web("https://www.gstatic.com/antigravity/a/logo.SVG"));
    for logo in [
        "http://www.gstatic.com/a.png",
        "https://www.gstatic.com.evil.com/a.png",
        "https://me@www.gstatic.com/a.png",
        "https://www.gstatic.com:444/a.png",
        "https://www.gstatic.com/a.gif",
        "https://raw.githubusercontent.com/openai/plugins/HEAD/../../../evil/x/HEAD/a.png",
        "https://raw.githubusercontent.com/openai/plugins/HEAD/%2e%2e/%2e%2e/%2E%2E/evil/x/a.png",
        "https://raw.githubusercontent.com/openai/plugins-evil/HEAD/a.png",
        "https://raw.githubusercontent.com/evil/plugins/HEAD/a.png",
        "/etc/a.png",
        "",
    ] {
        assert!(!is_web(logo), "{logo}");
    }
}

// -- one list -------------------------------------------------------------------------------

#[test]
fn a_plugin_in_several_marketplaces_is_one_card() {
    let own = [card(
        "notion",
        vec![offer("claude", at(catalog::CLAUDE_REPO, "external/notion"))],
    )];
    let said = json!({"available": [
        {"name": "notion", "marketplaceName": "claude-plugins-official", "source": "./external/notion", "installCount": 12, "description": "For the agent"},
        {"name": "notion", "marketplaceName": "anthropic-plugin-directory", "source": {"source": "url", "url": "https://github.com/someone/else.git", "sha": COMMIT}},
        {"name": "mine", "marketplaceName": "my-team", "source": {"source": "url", "url": "https://github.com/team/mine.git", "sha": COMMIT}}]});
    let command = claude_list(&said, &|_| None);
    let mut codex = card(
        "notion",
        vec![offer("codex", at(CODEX_REPO, "plugins/notion"))],
    );
    codex.maker = Some("Notion".into());
    codex.description = "For people".into();
    let cards = merged([&[codex][..], &command, &own]);
    assert_eq!(
        ids(&cards),
        ["notion", "mine@team/mine", "notion@someone/else"],
        "anyone can call theirs notion in the wider directory"
    );
    assert_eq!(markets_of(&cards[0]), ["claude", "codex"]);
    assert_eq!(cards[0].installs, 12);
    let said_in = |name: &str| cards[0].said_in(&market(name));
    assert_eq!(
        [said_in("claude"), said_in("codex")],
        ["For the agent", "For people"]
    );
    assert_eq!(cards[0].maker.as_deref(), Some("Notion"));
    assert_eq!(
        cards[0].from(&market("claude")),
        "From Claude Code · also in Codex"
    );
    assert_eq!(
        cards[0].from(&market("codex")),
        "From Codex · also in Claude Code"
    );
    assert_eq!(
        cards[1].from(&cards[1].offers[0].market.clone()),
        "From my-team"
    );
}

/// Claude Code's own list says neither which skills are whose, nor what it has already.
#[test]
fn a_marketplace_of_the_persons_is_read_from_claude_codes_copy() {
    let shares = |name: &str, skill: &str| json!({"name": name, "source": "./", "strict": false, "skills": [skill]});
    let files = |path: &std::path::Path| match &*path.to_str()?.replace('\\', "/") {
        "/c/skills/.claude-plugin/marketplace.json" => Some(json!({"plugins": [
            shares("docs", "./skills/pdf"), shares("examples", "./skills/art")]})),
        "/c/claude-plugins-official/.claude-plugin/marketplace.json" => Some(json!({"plugins": [
            {"name": "tidy", "source": "./tidy", "hooks": {"Stop": []}}]})),
        // One that is only a file on the web, and one of another server.
        "/c/web.json" => {
            Some(json!({"plugins": [{"name": "far", "source": "./x", "commands": "./go"}]}))
        }
        "/c/lab/.claude-plugin/marketplace.json" => {
            Some(json!({"plugins": [{"name": "near", "source": "./x"}]}))
        }
        _ => None,
    };
    let far = json!({"source": "url", "url": "https://github.com/acme/far.git"});
    let said = json!({
        "available": [
            {"name": "docs", "marketplaceName": "skills", "source": "./", "installCount": 3},
            {"name": "tidy", "marketplaceName": "claude-plugins-official", "source": "./tidy"},
            {"name": "far", "marketplaceName": "web", "source": far},
        ],
        "marketplaces": [
            {"name": "skills", "source": "github", "repo": "anthropics/skills", "ref": "v1", "installLocation": "/c/skills"},
            {"name": "claude-plugins-official", "source": "github", "repo": "anthropics/claude-plugins-official", "installLocation": "/c/claude-plugins-official"},
            {"name": "web", "source": "url", "url": "https://x.y/web.json", "installLocation": "/c/web.json"},
            {"name": "lab", "source": "git", "url": "https://gitlab.com/a/b.git", "installLocation": "/c/lab"},
            {"name": "lost", "source": "github", "repo": "a/b", "installLocation": "/c/lost"},
            "nonsense",
        ],
    });
    let list = claude_list(&said, &files);
    let has = |one: &Listing| {
        let offer = &one.offers[0];
        let manifest = offer.manifest.clone().unwrap_or_default();
        let manifest: Value = serde_json::from_str(&manifest).unwrap_or_default();
        (one.id.clone(), offer.market.0.clone(), manifest)
    };
    let has: Vec<_> = list.iter().map(has).collect();
    let is = |id: &str, market: &str, manifest: Value| (id.to_owned(), market.to_owned(), manifest);
    let own = Market::own("claude", "skills");
    assert_eq!(
        has,
        [
            is(
                "tidy",
                "claude",
                json!({"name": "tidy", "hooks": {"Stop": []}})
            ),
            is(
                "far",
                &Market::own("claude", "web").0,
                json!({"name": "far", "commands": "./go"})
            ),
            is(
                "docs",
                &own.0,
                json!({"name": "docs", "skills": ["./skills/pdf"]})
            ),
            is(
                "examples",
                &own.0,
                json!({"name": "examples", "skills": ["./skills/art"]})
            ),
        ]
    );
    let v1 = Source {
        version: Some("v1".into()),
        ..at("anthropics/skills", "")
    };
    assert_eq!(list[2].offers[0].source, v1);
    // Without its copies, only what says a whole address.
    let ids_of = |list: &[Listing]| ids(list).join(" ");
    assert_eq!(ids_of(&claude_list(&said, &|_| None)), "tidy far");
}

#[test]
fn what_claude_codes_copy_says_of_a_plugin_it_has() {
    let dir = tempfile::tempdir().unwrap();
    let plugins = dir.path().join("plugins");
    let write = |path: &str, said: &Value| {
        let file = dir.path().join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, said.to_string()).unwrap();
    };
    let entry = |plugin: &str, version: &str| {
        let folder = plugins.join("cache/acme").join(plugin).join(version);
        catalog::claude_entry(&folder).unwrap()
    };
    assert_eq!(entry("tidy", "1.0"), None);
    let list = |hook: &str| json!({"plugins": [{"name": "tidy", "hooks": hook}, {"name": "plain", "source": "./x"}]});
    let file = catalog::FILES[0];
    write(&format!("plugins/marketplaces/acme/{file}"), &list("./a"));
    assert!(entry("tidy", "1.0").unwrap().unwrap().contains("./a"));
    assert_eq!(entry("plain", "1.0"), Some(None));
    assert_eq!(entry("gone", "1.0"), None);
    // One that is a folder on this computer stays where it is.
    write(&format!("mine/{file}"), &list("./b"));
    let place = dir.path().join("mine");
    write(
        "plugins/known_marketplaces.json",
        &json!({"acme": {"installLocation": place}}),
    );
    assert!(entry("tidy", "1.0").unwrap().unwrap().contains("./b"));
    let elsewhere = plugins.join("other/acme/tidy/1.0");
    assert_eq!(catalog::claude_entry(&elsewhere).unwrap(), None);

    // Its folders' names have "-" for a dot, and two may have one name then.
    let refused = || catalog::claude_entry(&plugins.join("cache/a-c/tidy-v2/1.0"));
    let names = |names: &[&str]| {
        let all = names
            .iter()
            .map(|name| json!({"name": name, "hooks": format!("./{name}")}));
        json!({"plugins": all.collect::<Vec<_>>()})
    };
    write(
        "plugins/known_marketplaces.json",
        &json!({"a.c": {"installLocation": place}}),
    );
    write(&format!("mine/{file}"), &names(&["tidy.v2", "tidy"]));
    assert!(refused().unwrap().unwrap().unwrap().contains("./tidy.v2"));
    write(&format!("mine/{file}"), &names(&["tidy.v2", "tidy-v2"]));
    assert!(refused().is_err());
    // Claude Code reads this one, and Aere can't.
    std::fs::write(place.join(file), r#"{"plugins": [], "odd": "\ud800"}"#).unwrap();
    assert!(refused().is_err());
    assert_eq!(catalog::read_file(&place.join(file)), Some(Value::Null));
    assert_eq!(catalog::read_file(&place), None);
}

/// Claude Code has everything in "skills" too, unless the plugin's folder is the whole marketplace.
#[test]
fn a_skill_that_isn_t_named_is_there_all_the_same() {
    let manifest = |source: Value| {
        let said =
            json!({"plugins": [{"name": "one", "source": source, "skills": ["./skills/a"]}]});
        let list = file(&said, &market("claude"), "a/b", None);
        let manifest = list[0].offers[0].manifest.clone().unwrap();
        serde_json::from_str::<Value>(&manifest).unwrap()["skills"].clone()
    };
    let all = json!(["./skills", "./skills/a"]);
    assert_eq!(manifest(json!("./")), json!(["./skills/a"]));
    assert_eq!(manifest(json!("./plugins/one")), all);
    assert_eq!(manifest(json!({"source": "github", "repo": "c/d"})), all);
}

/// Others' skills go, but nothing that this one names somewhere.
#[test]
fn what_a_plugin_names_stays_with_it() {
    let keeps = |more: Value| {
        let mut files = Files::default();
        for name in ["a", "a-b", "b"] {
            files
                .put(&format!("skills/{name}/SKILL.md"), Vec::new())
                .unwrap();
        }
        let mut said = json!({"name": "one", "skills": ["./skills/A"]});
        said.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        complete(&mut files, &said.to_string()).unwrap();
        let there = |name: &&str| files.is_folder(&format!("skills/{name}"));
        ["a", "a-b", "b"]
            .into_iter()
            .filter(there)
            .collect::<Vec<_>>()
    };
    assert_eq!(keeps(json!({})), ["a"]);
    assert_eq!(keeps(json!({"hooks": "./skills/./b/h.json"})), ["a", "b"]);
    let runs = json!({"command": "${CLAUDE_PLUGIN_ROOT}/skills/b/run"});
    assert_eq!(keeps(json!({"mcpServers": {"x": runs}})), ["a", "b"]);
    assert_eq!(
        keeps(json!({"skills": ["./skills/a/more", "./skills/b"]})),
        ["a", "b"]
    );
}

#[test]
fn a_marketplace_that_can_t_be_read_offers_nothing() {
    let far = json!({"source": "url", "url": "https://github.com/acme/far.git"});
    let said = json!({
        "available": [{"name": "far", "marketplaceName": "acme", "source": far}],
        "marketplaces": [{"name": "acme", "source": "url", "installLocation": "/c"}],
    });
    assert_eq!(claude_list(&said, &|_| None).len(), 1);
    assert_eq!(claude_list(&said, &|_| Some(Value::Null)), []);
}

#[test]
fn what_one_list_says_of_a_commit_isnt_said_of_another() {
    let at_commit = |commit: &str| Source {
        version: Some(commit.into()),
        ..at("acme/tools", "a")
    };
    let of = |source: Source, manifest: Option<&str>| {
        let mut own = offer("claude", source);
        own.manifest = manifest.map(str::to_owned);
        vec![card("acme", vec![own])]
    };
    let one = |first: Vec<Listing>, second: Vec<Listing>| {
        let cards = merged([&first[..], &second]);
        assert_eq!(cards.len(), 1);
        cards[0].offers[0].clone()
    };
    let same = one(
        of(at_commit(COMMIT), None),
        of(at_commit(COMMIT), Some("{}")),
    );
    assert_eq!(same.manifest.as_deref(), Some("{}"));
    let other = one(
        of(at_commit(COMMIT), None),
        of(at_commit(LATER), Some("{}")),
    );
    assert_eq!((other.source, other.manifest), (at_commit(COMMIT), None));
    let named = one(
        of(at("acme/tools", "a"), Some("{}")),
        of(at_commit(LATER), None),
    );
    assert_eq!(named.source, at_commit(LATER));
}

#[test]
fn a_makers_name_is_only_a_name() {
    let said = |name: &str, maker: &str| {
        let said = json!({"plugins": [{"name": name, "source": "./a", "author": {"name": maker}}]});
        file(&said, &market("claude"), "acme/tools", None)
    };
    let maker = |maker: &str| said("a", maker).remove(0).maker.unwrap();
    assert_eq!(maker("Acme · From Claude Code"), "Acme From Claude Code");
    assert!(maker(&"long ".repeat(20)).chars().count() <= 31);
    // Nor is one of ours.
    for name in ["aere", "aere-notes", "Aere Notes"] {
        assert!(said(name, "x").is_empty(), "{name}");
    }
}

#[test]
fn another_plugin_of_the_same_name_is_never_taken_for_it() {
    let mine = Market::of_repo("me/market");
    let claude = [card(
        "github",
        vec![offer("claude", at(catalog::CLAUDE_REPO, "github"))],
    )];
    let own = [card(
        "github",
        vec![offer(&mine.0, at("me/market", "github"))],
    )];
    let cards = merged([&claude[..], &own]);
    assert_eq!(ids(&cards), ["github", "github@me/market"]);
    assert_eq!(markets_of(&cards[1]), [&mine.0]);
    // The same ids, whichever comes first.
    let good = card("foo", vec![offer("directory", at("good/foo", ""))]);
    let evil = card("foo", vec![offer("directory", at("evil/foo", ""))]);
    for lists in [[good.clone(), evil.clone()], [evil, good]] {
        let cards = merged([&lists[..]]);
        let mut ids = ids(&cards);
        ids.sort_unstable();
        assert_eq!(ids, ["foo@evil/foo", "foo@good/foo"]);
    }
    let two = [
        card("a-b", vec![offer("claude", at("x/m", "a_b"))]),
        card("a-b", vec![offer("claude", at("x/m", "a-b"))]),
    ];
    assert_eq!(
        merged([&two[..]]).len(),
        2,
        "two of one marketplace stay two"
    );
}

#[test]
fn a_plugin_is_found() {
    let mut figma = card("figma", vec![offer("claude", at("a/figma", ""))]);
    let mut linear = card("linear", vec![offer("claude", at("a/linear", ""))]);
    let mut other = card("boards", vec![offer("directory", at("b/b", ""))]);
    (figma.kind, figma.installs) = (Some(Kind::Design), 10);
    (linear.kind, linear.installs) = (Some(Kind::Work), 900);
    other.description = "Works with Fígma".into();
    let cards = [other, figma, linear];
    let names = |typed: &str, kind, market: Option<&Market>| -> Vec<String> {
        let found = found(&cards, typed, kind, market).into_iter();
        found.map(|card| card.id.clone()).collect()
    };
    assert_eq!(names("", None, None), ["linear", "figma"]);
    assert_eq!(names("", Some(Kind::Design), None), ["figma"]);
    assert_eq!(
        names(" FIGMA ", Some(Kind::Work), None),
        ["figma", "boards"],
        "typing looks through all of them"
    );
    assert_eq!(names("", None, Some(&market("directory"))), ["boards"]);
    assert!(names("nothing like it", None, None).is_empty());
}

// -- archives ---------------------------------------------------------------------------------

/// A repository's archive as GitHub makes it: the commit first, then everything under one folder.
fn packed(entries: &[(&str, EntryType, &str)], commit: Option<&str>) -> Vec<u8> {
    let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    if let Some(commit) = commit {
        let words = format!("52 comment={commit}\n");
        assert_eq!(words.len(), 52);
        let mut header = tar::Header::new_ustar();
        header.set_entry_type(EntryType::XGlobalHeader);
        header.set_path("pax_global_header").unwrap();
        header.set_size(52);
        header.set_cksum();
        tar.append(&header, words.as_bytes()).unwrap();
    }
    for (path, kind, text) in entries {
        let name = format!("tools-1/{path}");
        // (GitHub's long names.)
        if name.len() > 99 {
            tar.append_pax_extensions([("path", name.as_bytes())])
                .unwrap();
        }
        let mut header = tar::Header::new_ustar();
        header.set_entry_type(*kind);
        header.set_mode(if text.starts_with("#!") { 0o755 } else { 0o644 });
        // (The library would refuse the bad ones.)
        let field = &mut header.as_old_mut().name;
        let some = &name.as_bytes()[..name.len().min(field.len())];
        field[..some.len()].copy_from_slice(some);
        let is_link = *kind == EntryType::Symlink;
        if is_link {
            header.set_link_name_literal(text).unwrap();
        }
        let data = if is_link { "" } else { text };
        header.set_size(data.len() as u64);
        header.set_cksum();
        tar.append(&header, data.as_bytes()).unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap()
}

const FILE: EntryType = EntryType::Regular;
const FOLDER: EntryType = EntryType::Directory;
const LINK: EntryType = EntryType::Symlink;

fn names(files: &Files) -> Vec<&str> {
    files.all().map(|(path, _)| path).collect()
}

fn text<'a>(files: &'a Files, path: &str) -> &'a str {
    str::from_utf8(&files.get(path).unwrap().bytes).unwrap()
}

#[test]
fn only_the_plugin_comes_out_of_an_archive() {
    let long = format!("p/one/{}end.md", "deep/".repeat(25));
    let made = packed(
        &[
            ("", FOLDER, ""),
            ("README.md", FILE, "no"),
            ("p/", FOLDER, ""),
            ("p/one/", FOLDER, ""),
            ("p/one/a.md", FILE, "hello"),
            ("p/one/run.sh", FILE, "#!/bin/sh"),
            ("p/one/.git/config", FILE, "no"),
            (&long, FILE, "far"),
            ("p/one/in", LINK, "a.md"),
            ("p/one/out", LINK, "../two/b.md"),
            ("p/one/abs", LINK, "/etc/passwd"),
            ("p/one/../two/up.md", FILE, "no"),
            ("p/one/pipe", EntryType::Fifo, ""),
            ("p/onemore/c.md", FILE, "no"),
        ],
        Some(COMMIT),
    );
    let (files, commit) = untar(&made[..], "p/one", &never).unwrap();
    assert_eq!(commit.as_deref(), Some(COMMIT));
    let deep = &long["p/one/".len()..];
    assert_eq!(names(&files), ["a.md", deep, "in", "run.sh"]);
    assert_eq!(text(&files, deep), "far");
    assert_eq!(text(&files, "in"), "hello");
    assert!(files.get("run.sh").unwrap().runs && !files.get("a.md").unwrap().runs);
    let why = |path| untar(&made[..], path, &never).unwrap_err().0;
    assert_eq!(
        why("nowhere"),
        "The plugin isn’t where its marketplace says it is."
    );
    assert_eq!(
        why("README.md"),
        "The plugin isn’t where its marketplace says it is."
    );
    assert!(untar(&made[..], "../x", &never).is_err());
}

#[test]
fn a_broken_or_huge_archive_is_refused() {
    let made = packed(&[("a.md", FILE, &"x".repeat(4000))], None);
    assert_eq!(
        untar(&made[..], "", &never).unwrap().1,
        None,
        "it says no commit"
    );
    // Cut somewhere, and at the very end, which only gzip notices.
    for end in [10, 60, made.len() - 6] {
        let why = untar(&made[..end], "", &never).unwrap_err().0;
        assert_eq!(
            why, "The download was incomplete. Try again.",
            "{end} bytes"
        );
    }
    let all: Vec<String> = (0..=MAX_PLUGIN_FILES).map(|n| format!("f{n}")).collect();
    let all: Vec<_> = all.iter().map(|name| (name.as_str(), FILE, "")).collect();
    let too_big = too_big::<()>().unwrap_err();
    let why = untar(&packed(&all, None)[..], "", &never).unwrap_err();
    assert_eq!(why, too_big);
    // One that says it is bigger than it is makes no room for it.
    let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    let size = u64::MAX.to_string();
    tar.append_pax_extensions([("size", size.as_bytes())])
        .unwrap();
    let huge = tar.into_inner().unwrap().finish().unwrap();
    assert_eq!(untar(&huge[..], "", &never).unwrap_err(), too_big);
    // Or in the usual place.
    let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    let mut header = tar::Header::new_ustar();
    header.set_path("tools-1/a.md").unwrap();
    header.set_size(MAX_PLUGIN_BYTES + 1);
    header.set_cksum();
    tar.append(&header, &b"x"[..]).unwrap();
    let huge = tar.into_inner().unwrap().finish().unwrap();
    assert_eq!(untar(&huge[..], "", &never).unwrap_err(), too_big);
    // Nobody waits for it any more.
    assert!(untar(&made[..], "", &|| true).is_err());
}

#[test]
fn a_link_cant_lead_out_by_another_one() {
    // "x/y" leads to the plugin itself, so on a disk a link made through it would be a step further out than it says. Here only names count, and
    // what comes of it is a copy of a file that is in the plugin.
    let made = packed(
        &[
            ("x/", FOLDER, ""),
            ("x/y", LINK, ".."),
            ("x/y/out", LINK, "../../a.md"),
            ("a.md", FILE, "a"),
        ],
        None,
    );
    let (files, _) = untar(&made[..], "", &never).unwrap();
    assert_eq!(names(&files), ["a.md", "x/y/out"]);
    assert_eq!(text(&files, "x/y/out"), "a");
}

fn zipped(entries: &[(&str, u32, &str)]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, mode, text) in entries {
        // (Made on Windows it would say nothing of what runs.)
        let options = SimpleFileOptions::default()
            .system(zip::System::Unix)
            .unix_permissions(*mode);
        if *mode & 0o170_000 == 0o120_000 {
            zip.add_symlink(*name, *text, options).unwrap();
            continue;
        }
        zip.start_file(*name, options).unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

#[test]
fn a_zip_is_unpacked_or_refused() {
    let good = zipped(&[
        ("plugin.json", 0o644, "{}"),
        ("skills/a/run.sh", 0o755, "#!/bin/sh"),
        (".git/config", 0o644, "x"),
        ("skills/.DS_Store", 0o644, "x"),
    ]);
    let files = unzip(&good).unwrap();
    assert_eq!(names(&files), ["plugin.json", "skills/a/run.sh"]);
    assert!(files.get("skills/a/run.sh").unwrap().runs);
    let why = |zip: &[u8]| unzip(zip).unwrap_err().0;
    assert_eq!(
        why(&zipped(&[("../evil", 0o644, "x")])),
        "The plugin has a file with a name Aere can’t use."
    );
    assert_eq!(
        why(&zipped(&[("a", 0o120_777, "/etc/passwd")])),
        "Its files are packed in a way Aere can’t open."
    );
    let broken = "The download was incomplete. Try again.";
    assert_eq!(why(b"<html>"), broken);
    assert_eq!(why(&good[..good.len() - 30]), broken);
    // A byte of a file that isn't as it was.
    let mut other = zipped(&[("a", 0o644, "hello hello")]);
    other[31] ^= 1;
    assert_eq!(why(&other), broken);
    let all: Vec<String> = (0..=MAX_PLUGIN_FILES).map(|n| format!("f{n}")).collect();
    let all: Vec<_> = all.iter().map(|name| (name.as_str(), 0o644, "")).collect();
    assert_eq!(unzip(&zipped(&all)), too_big());
    // One that says it is bigger than it is makes no room for it.
    let mut huge = zipped(&[("a", 0o644, "hello")]);
    let mut at = (0..huge.len()).filter(|at| huge[*at..].starts_with(b"PK\x01\x02"));
    let at = at.next().unwrap() + 24;
    let size = (MAX_PLUGIN_BYTES + 1) as u32;
    huge[at..at + 4].copy_from_slice(&size.to_le_bytes());
    assert_eq!(unzip(&huge), too_big());
}

// -- looking at a plugin ----------------------------------------------------------------------

#[test]
fn a_plugin_is_looked_at() {
    let dir = tempfile::tempdir().unwrap();
    let (web, archives) = (Shelf::default(), Archives::new(dir.path().join("a")));
    let skill = |name: &str| SKILL.replace("release-notes", name);
    let made = packed(
        &[
            ("plugins/docs/skills/pdf/SKILL.md", FILE, &skill("pdf")),
            ("plugins/docs/skills/other/SKILL.md", FILE, &skill("other")),
            ("plugins/empty/README.md", FILE, "nothing"),
        ],
        Some(COMMIT),
    );
    let mut docs = offer("claude", at("acme/tools", "plugins/docs"));
    let head = "https://codeload.github.com/acme/tools/tar.gz/HEAD";
    assert_eq!(address(&docs.source).as_deref(), Some(head));
    web.put(head, Ok(made.clone()));
    let look = |offer: &Offer| Look::at(offer, &web, &archives, &never);

    let whole = look(&docs).unwrap();
    assert_eq!(whole.contents.skills.len(), 2);
    let commit = whole.source.version.as_deref();
    assert_eq!(commit, Some(COMMIT), "the commit it really was");
    // Without a manifest it is what its marketplace says: another plugin's skill beside it isn't part of it.
    docs.manifest = Some(json!({"name": "docs", "skills": ["./skills/pdf"]}).to_string());
    let part = look(&docs).unwrap();
    assert_eq!(part.contents.name.as_deref(), Some("docs"));
    assert_eq!(part.contents.skills.len(), 1);
    assert_eq!(part.contents.skills[0].path, "skills/pdf");
    let empty = look(&offer("claude", at("acme/tools", "plugins/empty")));
    assert_eq!(
        empty.unwrap_err().0,
        "There is nothing in it that agents can use."
    );
    assert_eq!(
        web.asked(),
        [head],
        "one download for all from one repository"
    );

    // Another repository's takes its place.
    let other = offer("claude", at("acme/other", ""));
    let other_address = address(&other.source).unwrap();
    web.put(&other_address, Ok(made[..60].to_vec()));
    assert!(look(&other).is_err());
    web.put(
        &other_address,
        Ok(packed(&[("SKILL.md", FILE, SKILL)], None)),
    );
    let one = look(&other).unwrap();
    assert_eq!(one.source, other.source, "it said no commit");
    assert_eq!(
        web.asked(),
        [&*other_address, &*other_address],
        "a broken one isn't kept"
    );
    // One that is closed while its files are unpacked leaves the archive to the next.
    let checks = AtomicUsize::new(0);
    let soon = || checks.fetch_add(1, Relaxed) > 0;
    assert!(Look::at(&other, &web, &archives, &soon).is_err());
    look(&other).unwrap();
    assert_eq!(web.asked(), Vec::<String>::new());
    assert!(archives.tidy(false).is_some());
    assert_eq!(archives.tidy(true), None);
    look(&other).unwrap();
    assert_eq!(web.asked(), [&*other_address]);
    let left = || std::fs::read_dir(dir.path().join("a")).unwrap().count();
    if cfg!(unix) {
        assert_eq!(left(), 0, "nobody else sees it");
    }
    archives.tidy(true);
    assert_eq!(left(), 0);
    // The one it says to use, whatever is in its name.
    let tagged = Source {
        version: Some("feature/one two".into()),
        ..at("a/b", "")
    };
    let tagged = address(&tagged).unwrap();
    assert!(
        tagged.ends_with("/a/b/tar.gz/feature/one%20two"),
        "{tagged}"
    );
}

#[test]
fn only_the_very_zip_its_marketplace_names_is_taken() {
    let dir = tempfile::tempdir().unwrap();
    let (web, archives) = (Shelf::default(), Archives::new(dir.path().into()));
    let zip = zipped(&[
        ("plugin.json", 0o644, r#"{"name": "acme"}"#),
        ("skills/a/SKILL.md", 0o644, SKILL),
    ]);
    let sum: String = (Sha256::digest(&zip).iter())
        .map(|b| format!("{b:02x}"))
        .collect();
    let url = "https://www.gstatic.com/antigravity/plugins/acme.zip";
    let mut offer = offer(
        "antigravity",
        Source {
            archive: Some(url.into()),
            version: Some(sum),
            ..Source::default()
        },
    );
    web.put(url, Ok(zip));
    let look = Look::at(&offer, &web, &archives, &never).unwrap();
    assert_eq!(look.contents.skills.len(), 1);
    assert_eq!(look.source, offer.source);
    offer.source.version = Some("ab".repeat(32));
    let why = Look::at(&offer, &web, &archives, &never).unwrap_err().0;
    assert_eq!(
        why,
        "Its files aren’t the ones its marketplace describes. Try again later."
    );
    web.put(url, Err(Failure::NotThere));
    let why = Look::at(&offer, &web, &archives, &never).unwrap_err().0;
    assert_eq!(why, "Its files aren’t where its marketplace says they are.");
}

// -- a server that doesn't answer ------------------------------------------------------------

struct Busy(AtomicUsize, Vec<Answer>);

impl Web for Busy {
    fn get(
        &self,
        _: &str,
        _: u64,
        into: &mut dyn Write,
        _: &dyn Fn() -> bool,
    ) -> Result<(), Failure> {
        let ix = self.0.fetch_add(1, Relaxed);
        let bytes = self.1[ix.min(self.1.len() - 1)].clone()?;
        into.write_all(&bytes).map_err(|_| Failure::Unreachable)
    }
}

#[test]
fn a_busy_server_is_asked_again() {
    let ask = |answers: Vec<Answer>, is_stubborn| {
        let web = Busy(AtomicUsize::new(0), answers);
        let patience = Patience {
            tries: 3,
            rest: Duration::from_millis(1),
            is_stubborn,
        };
        let mut into = Vec::new();
        let done = get(&web, "x", 9, &mut into, patience, &never);
        (done.map(|()| into), web.0.load(Relaxed))
    };
    for busy in [Failure::Busy, Failure::TooOften] {
        let answers = vec![Err(busy), Err(busy), Ok(b"x".to_vec())];
        assert_eq!(ask(answers, true), (Ok(b"x".to_vec()), 3));
    }
    for (failure, is_stubborn, times) in [
        (Failure::Busy, false, 3),
        (Failure::TooOften, true, 3),
        (Failure::TooOften, false, 1),
        (Failure::NotThere, true, 1),
        (Failure::Unreachable, true, 1),
    ] {
        let asked = ask(vec![Err(failure)], is_stubborn);
        assert_eq!(asked, (Err(failure), times), "{failure:?}");
    }
    // Nobody waits for it any more while it rests: it isn't asked again.
    let web = Busy(AtomicUsize::new(0), vec![Err(Failure::Busy)]);
    let patience = Patience {
        rest: Duration::from_secs(3600),
        ..Patience::LONG
    };
    let is_stopped = || web.0.load(Relaxed) > 0;
    let done = get(&web, "x", 9, &mut Vec::new(), patience, &is_stopped);
    assert_eq!((done, web.0.load(Relaxed)), (Err(Failure::Stopped), 1));
}

// -- all the marketplaces ---------------------------------------------------------------------

#[derive(Default)]
struct Agents {
    claude: Mutex<Option<Value>>,
    codex_fails: std::sync::atomic::AtomicBool,
}

impl Own for Agents {
    fn claude(&self) -> Result<Option<Value>, String> {
        Ok(self.claude.lock().unwrap().clone())
    }

    fn codex(&self) -> Result<Option<Value>, String> {
        match self.codex_fails.load(Relaxed) {
            true => Err("it stopped".into()),
            false => Ok(None),
        }
    }
}

struct Setup {
    web: Arc<Shelf>,
    agents: Arc<Agents>,
    markets: Arc<Markets>,
    heard: Arc<AtomicUsize>,
    dir: tempfile::TempDir,
}

fn openai_file() -> Value {
    let local = |name: &str, kind: &str| json!({"name": name, "source": {"source": "local", "path": format!("./plugins/{name}")}, "category": kind});
    json!({"name": "openai-api-curated", "plugins": [
        local("linear", "Productivity"), local("sly", "Design"), local("busy-one", "Developer Tools"),
        {"name": "gone", "source": {"source": "local", "path": "./plugins/gone"}, "policy": {"installation": "NOT_AVAILABLE"}},
        {"name": "elsewhere", "policy": {"installation": "AVAILABLE"}, "source": {"source": "git-subdir", "url": "https://github.com/acme/tools.git", "path": "a/b"}}]})
}

fn manifest_of(plugin: &str) -> String {
    raw(
        CODEX_REPO,
        &format!("plugins/{plugin}/.codex-plugin/plugin.json"),
    )
}

/// The person added a marketplace in a terminal: it is there the next time they open one.
#[test]
fn what_the_agents_say_is_asked_again_when_a_marketplace_opens() {
    let mut it = setup(QUICK);
    it.open();
    let far = json!({"source": "url", "url": "https://github.com/acme/far.git"});
    let said = json!({"available": [{"name": "far", "marketplaceName": "acme", "source": far}]});
    *it.agents.claude.lock().unwrap() = Some(said);
    let has = |it: &Setup| {
        it.markets
            .cards()
            .iter()
            .any(|card| card.id.starts_with("far@"))
    };
    it.markets.open();
    assert!(!it.markets.is_loading(), "they were read just now");
    let end = Instant::now() + Duration::from_secs(60);
    while Arc::strong_count(&it.markets) > 1 && Instant::now() < end {
        std::thread::yield_now();
    }
    Arc::get_mut(&mut it.markets).unwrap().times.own_kept_for = Duration::ZERO;
    assert!(it.open().is_empty() && !has(&it), "only when it opens");
    it.web.asked();
    it.markets.open();
    let asked = it.open();
    assert!(has(&it) && asked.is_empty(), "{asked:?}");
}

/// All answer, except for one of Codex's manifests.
fn setup(times: Times) -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let web = Arc::new(Shelf::default());
    let one = json!({"plugins": [{"name": "claudes", "source": "./claudes"}]});
    web.put_json(raw(catalog::CLAUDE_REPO, catalog::FILES[0]), &one);
    web.put_json(raw(CODEX_REPO, CODEX_FILE), &openai_file());
    web.put_json(
        manifest_of("linear"),
        &json!({"name": "linear", "version": "5.0.1", "author": {"name": "Linear Orbit"},
            "interface": {"displayName": "Linear", "shortDescription": "Plan and build products", "category": "Productivity",
                          "logo": "./assets/my logo.png"}}),
    );
    let sly = json!({"description": "Only this", "interface": {"logo": "../../../../evil/x.png"}});
    web.put_json(manifest_of("sly"), &sly);
    web.put(manifest_of("busy-one"), Err(Failure::Unreachable));
    for (name, file) in ["one", "two"].iter().zip(catalog::ANTIGRAVITY_FILES) {
        let url = format!("https://www.gstatic.com/antigravity/{name}.zip");
        let source = json!({"type": "archive", "url": url, "sha256": "ab".repeat(32)});
        let said = json!({"plugins": [{"name": name, "source": source}]});
        web.put_json(file, &said);
    }
    let (agents, heard) = (
        Arc::new(Agents::default()),
        Arc::new(AtomicUsize::default()),
    );
    let hears = heard.clone();
    let mut markets = Markets::new(
        dir.path().join("marketplaces.json"),
        web.clone(),
        agents.clone(),
        Arc::new(Archives::new(dir.path().join("archives"))),
        move || {
            hears.fetch_add(1, Relaxed);
        },
    );
    markets.times = times;
    Setup {
        web,
        agents,
        markets: Arc::new(markets),
        heard,
        dir,
    }
}

const QUICK: Times = Times {
    kept_for: Duration::from_secs(3600),
    own_kept_for: Duration::from_secs(3600),
    asked_again_after: Duration::from_secs(120),
    manifests: Duration::from_secs(60),
    rest: Duration::from_millis(1),
};

impl Setup {
    /// Opens the marketplace, and waits until everything is there. What was asked for.
    fn open(&self) -> Vec<String> {
        self.web.asked();
        self.markets.load();
        let end = Instant::now() + Duration::from_secs(60);
        while self.markets.is_loading() {
            assert!(Instant::now() < end, "it loads for ever");
            std::thread::sleep(Duration::from_millis(2));
        }
        self.web.asked()
    }

    fn card(&self, id: &str) -> Listing {
        let cards = self.markets.cards();
        let card = cards.iter().find(|card| card.id == id);
        card.unwrap_or_else(|| panic!("{id} isn't in {:?}", ids(&cards)))
            .clone()
    }
}

#[test]
fn all_marketplaces_are_one_list() {
    let it = setup(QUICK);
    *it.agents.claude.lock().unwrap() = Some(json!({"available": [
        {"name": "claudes", "marketplaceName": "claude-plugins-official", "source": "./claudes", "installCount": 7}]}));
    it.open();
    let cards = it.markets.cards();
    let mut all = ids(&cards);
    all.sort_unstable();
    assert_eq!(
        all,
        [
            "busy-one",
            "claudes",
            "elsewhere",
            "linear",
            "one",
            "sly",
            "two"
        ]
    );
    assert_eq!(it.markets.failed(), []);
    assert_eq!(it.card("claudes").installs, 7);
    // At the start, and once for each (the last a moment after it was read).
    let end = Instant::now() + Duration::from_secs(60);
    while it.heard.load(Relaxed) < 7 {
        assert!(Instant::now() < end, "{} times", it.heard.load(Relaxed));
        std::thread::sleep(Duration::from_millis(2));
    }

    // OpenAI's has its words and pictures in the plugins' own manifests.
    let linear = it.card("linear");
    assert_eq!(linear.description, "Plan and build products");
    assert_eq!(linear.maker.as_deref(), Some("Linear Orbit"));
    assert_eq!(linear.kind, Some(Kind::Work));
    let logo = raw(CODEX_REPO, "plugins/linear/assets/my logo.png");
    assert_eq!(linear.logo, Some(logo));
    assert_eq!(linear.offers[0].version.as_deref(), Some("5.0.1"));
    assert_eq!(linear.offers[0].source, at(CODEX_REPO, "plugins/linear"));
    let sly = it.card("sly");
    assert_eq!(sly.description, "Only this");
    assert_eq!(sly.kind, Some(Kind::Design));
    assert_eq!(sly.logo, None, "no picture from outside the plugin");
    let busy = it.card("busy-one");
    assert_eq!(
        busy.name, "Busy One",
        "one whose manifest can't be read has its name"
    );
}

#[test]
fn each_list_is_kept_by_itself() {
    let mut it = setup(QUICK);
    let codex = raw(CODEX_REPO, CODEX_FILE);
    let claude = raw(catalog::CLAUDE_REPO, catalog::FILES[0]);
    it.web.put(&codex, Err(Failure::Unreachable));
    it.agents.codex_fails.store(true, Relaxed);
    let asked = it.open();
    assert!(asked.contains(&codex) && asked.contains(&claude));
    let own = market("codex:your own Codex marketplaces");
    assert_eq!(it.markets.failed(), [market("codex"), own.clone()]);
    assert_eq!(it.card("claudes").id, "claudes");
    assert!(it.open().is_empty(), "back from a card, nobody is asked");
    // This computer has no thread left for them: they wait like the others.
    let other = setup(QUICK);
    other.markets.give_up(other.markets.asks());
    assert!(!other.markets.is_loading());
    assert!(other.open().is_empty(), "not over and over");

    // Two minutes later: only those that failed. Some of it comes: shown, and asked for again soon.
    let set = |it: &mut Setup, kept_for, asked_again_after| {
        let markets = Arc::get_mut(&mut it.markets);
        let markets = markets.expect("nothing is on its way");
        (markets.times.kept_for, markets.times.asked_again_after) = (kept_for, asked_again_after);
    };
    let (long, now) = (Duration::from_secs(3600), Duration::ZERO);
    let wait = |it: &Setup| {
        // (A thread that is done can hold it for a moment longer.)
        let end = Instant::now() + Duration::from_secs(60);
        while Arc::strong_count(&it.markets) > 1 && Instant::now() < end {
            std::thread::yield_now();
        }
    };
    it.agents.codex_fails.store(false, Relaxed);
    it.web.put_json(&codex, &openai_file());
    wait(&it);
    set(&mut it, long, now);
    let asked = it.open();
    assert!(
        asked.contains(&codex) && !asked.contains(&claude),
        "{asked:?}"
    );
    assert_eq!(it.markets.failed(), []);
    assert_eq!(it.card("linear").name, "Linear");
    // It fails with an older one to show: that stays, and nothing is said.
    it.web.put(&codex, Err(Failure::Busy));
    let asked = it.open();
    assert_eq!(asked, vec![codex.clone(); 6], "a busy one is asked again");
    assert_eq!(it.markets.failed(), []);
    assert_eq!(it.card("linear").name, "Linear");
    // One manifest can't be read now: its words stay as they were. All of it there: kept for its hour.
    it.web.put_json(&codex, &openai_file());
    it.web.put(manifest_of("linear"), Err(Failure::Unreachable));
    it.open();
    assert_eq!(it.card("linear").description, "Plan and build products");
    it.web.put(manifest_of("busy-one"), Err(Failure::NotThere));
    it.web
        .put_json(manifest_of("linear"), &json!({"version": "6"}));
    assert!(it.open().contains(&codex));
    assert_eq!(it.card("linear").offers[0].version.as_deref(), Some("6"));
    assert!(it.open().is_empty());
    wait(&it);
    set(&mut it, now, long);
    assert!(it.open().contains(&claude), "an hour later");
}

#[test]
fn codexs_server_isnt_asked_on_when_it_says_too_often() {
    let it = setup(QUICK);
    let many: Vec<Value> = (0..40)
        .map(|n| json!({"name": format!("p{n}"), "source": {"source": "local", "path": format!("./plugins/p{n}")}}))
        .collect();
    let file = raw(CODEX_REPO, CODEX_FILE);
    it.web.put_json(file, &json!({"plugins": many}));
    it.web.put_json(manifest_of("p0"), &json!({"version": "1"}));
    for n in 1..40 {
        let manifest = manifest_of(&format!("p{n}"));
        it.web.put(manifest, Err(Failure::TooOften));
    }
    let asked = it.open();
    let manifests = asked.iter().filter(|at| at.ends_with("plugin.json"));
    assert!(manifests.count() < 40, "only those already on their way");
    assert_eq!(it.card("p39").name, "P39", "the others have their names");
}

#[test]
fn the_person_adds_a_marketplace() {
    let it = setup(QUICK);
    let markets = &it.markets;
    let mine = raw("me/tools", catalog::FILES[1]);
    let said = json!({"plugins": [{"name": "mine", "source": "./mine"}]});
    it.web.put_json(&mine, &said);
    let why = |typed: &str| markets.add(typed).unwrap_err().0;
    assert_eq!(
        why("hello"),
        "Type a repository on GitHub, like owner/name."
    );
    assert!(why("me/tools#dev").starts_with("Leave out"));
    assert_eq!(
        why("Anthropics/Claude-Plugins-Official"),
        "Claude Code’s own marketplace is here already."
    );
    assert_eq!(
        why("me/other"),
        "me/other has no marketplace Aere can read."
    );
    let moved = raw("me/was", catalog::FILES[0]);
    it.web.put(&moved, Err(Failure::Moved));
    it.web
        .put(raw("me/was", catalog::FILES[1]), Err(Failure::Moved));
    assert_eq!(
        why("me/was"),
        "me/was has another name on GitHub now. Type that one."
    );
    assert_eq!(
        markets.add("https://github.com/me/tools").as_deref(),
        Ok("me/tools")
    );
    assert_eq!(why("Me/Tools"), "Me/Tools is here already.");
    assert_eq!(markets.added(), ["me/tools"]);
    assert_eq!(markets_of(&it.card("mine@me/tools")), ["github:me/tools"]);
    assert!(!it.open().contains(&mine), "it was just read");

    markets.remove("me/tools").unwrap();
    markets.remove("me/tools").unwrap();
    assert_eq!(markets.added(), Vec::<String>::new());
    assert!(!ids(&markets.cards()).contains(&"mine@me/tools"));
    markets.put_back("me/tools").unwrap();
    assert_eq!(markets.added(), ["me/tools"]);
    it.card("mine@me/tools");
    assert!(markets.put_back("me/tools").is_err(), "once");

    // The next Aere has it, and only what can be asked for.
    let file = it.dir.path().join("marketplaces.json");
    std::fs::write(&file, r#"{"github": ["me/tools", "../x", "a/b?c"]}"#).unwrap();
    assert_eq!(markets.added(), ["me/tools"]);
    let full: Vec<String> = (0..MAX_ADDED).map(|n| format!("a/r{n}")).collect();
    std::fs::write(&file, json!({"github": full}).to_string()).unwrap();
    assert!(why("me/tools").starts_with("Aere can keep 20"));
    std::fs::write(&file, "nonsense").unwrap();
    assert_eq!(markets.added(), Vec::<String>::new());
}

#[test]
fn a_projects_plugin_knows_its_card_and_its_update() {
    let it = setup(QUICK);
    it.open();
    let of = |listing: &str, source: Source, offered: Option<&str>| Plugin {
        id: listing.into(),
        name: "P".into(),
        description: String::new(),
        listing: listing.into(),
        market: market("codex"),
        source,
        version: None,
        offered: offered.map(str::to_owned),
        contents: Contents::default(),
        is_on: true,
        logo: None,
    };
    let had = Source {
        version: Some(LATER.into()),
        ..at(CODEX_REPO, "plugins/linear")
    };
    let old = of("linear", had.clone(), Some("4.9"));
    assert_eq!(it.markets.card_of(&old).unwrap().id, "linear");
    let update = it.markets.update_for(&old).unwrap();
    assert_eq!(update.version.as_deref(), Some("5.0.1"));
    assert_eq!(
        it.markets.update_for(&of("linear", had, Some("5.0.1"))),
        None
    );
    // Another plugin has its name by now, or its place.
    let other = of("linear", at("someone/else", ""), None);
    assert_eq!(it.markets.card_of(&other), None);
    let beside = of("other", at(CODEX_REPO, "plugins/linear"), None);
    assert_eq!(it.markets.card_of(&beside), None);
    let named = of(
        "linear@someone/else",
        at(CODEX_REPO, "plugins/linear"),
        None,
    );
    assert_eq!(it.markets.card_of(&named).unwrap().id, "linear");
}

// -- pictures -----------------------------------------------------------------------------------

#[test]
fn a_picture_is_asked_for_once() {
    let dir = tempfile::tempdir().unwrap();
    let (web, pictures) = (Shelf::default(), Pictures::new(dir.path().join("p")));
    let logo = "https://www.gstatic.com/antigravity/a.svg";
    web.put(logo, Ok(b"<html>busy</html>".to_vec()));
    assert_eq!(pictures.get(logo, &web), None);
    web.put(logo, Ok(b"<?xml?><svg/>".to_vec()));
    for _ in 0..2 {
        let picture = pictures.get(logo, &web);
        assert_eq!(picture.as_deref(), Some(&b"<?xml?><svg/>"[..]));
    }
    assert_eq!(web.asked().len(), 2, "kept once it is one");
    let evil = "https://evil.com/a.svg";
    web.put(evil, Ok(b"<svg/>".to_vec()));
    assert_eq!(pictures.get(evil, &web), None);
    assert!(web.asked().is_empty());
    // A file of Codex's.
    let file = dir.path().join("logo.png");
    assert_eq!(pictures.get(&file.to_string_lossy(), &web), None);
    std::fs::write(&file, b"\x89PNG\r\n\x1a\nrest").unwrap();
    assert!(pictures.get(&file.to_string_lossy(), &web).is_some());
    std::fs::write(&file, b"a key").unwrap();
    assert_eq!(pictures.get(&file.to_string_lossy(), &web), None);
}

// -- words ---------------------------------------------------------------------------------------

#[test]
fn what_a_plugin_brings_is_said_in_words() {
    let pairs = |name: &str, value: &str| [(name.to_owned(), value.to_owned())].into();
    let web = Recipe {
        url: Some("https://mcp.acme.com/mcp".into()),
        headers: pairs("X-Key", "${ACME_TOKEN}"),
        ..Recipe::default()
    };
    let program = Recipe {
        command: Some("/opt/tools/run".into()),
        env: pairs("OTHER", "${OTHER}"),
        folder: Some("app".into()),
        optional: vec!["OTHER".into()],
        ..Recipe::default()
    };
    let there = Recipe {
        url: Some("https://${MY_HOST}/mcp".into()),
        ..Recipe::default()
    };
    let server = |name: &str, recipe| PluginServer {
        name: name.into(),
        recipe,
    };
    let mut contents = Contents {
        servers: vec![
            server("api", web),
            server("local", program),
            server("own", there),
        ],
        ..Contents::default()
    };
    let wish = aere_kit::Wish {
        title: "Acme key".into(),
        help: "Create one in Settings.".into(),
    };
    contents.asks.insert("ACME_TOKEN".into(), wish);
    let asked = words::asked(&contents);
    let help: Vec<_> = asked
        .iter()
        .map(|one| (one.title.as_str(), one.help.as_str()))
        .collect();
    assert_eq!(
        help,
        [
            (
                "Acme key",
                "Only mcp.acme.com gets it. Its maker says: “Create one in Settings.”"
            ),
            (
                "OTHER",
                "Only a program of its own gets it. You can leave it empty."
            ),
            ("MY_HOST", "Its tools are there."),
        ]
    );
    assert!(asked[2].is_address && !asked[0].is_address && !asked[1].is_address);
    assert_eq!(
        words::places(&contents),
        "Connects to mcp.acme.com and the address you give it, runs a program of its own on this computer"
    );
    assert_eq!(words::brings(&contents), "Tools");
    assert_eq!(words::scripts(&contents), None);

    let event = |name: &str| When::Event(name.into());
    let all = [
        event("SessionStart"),
        event("SessionStart"),
        event("Stop"),
        event("New"),
        When::Programs,
        When::Workflow,
    ];
    contents.hooks = Vec::from(all.map(|when| Hook {
        when,
        command: "x".into(),
    }));
    assert_eq!(
        words::scripts(&contents).unwrap(),
        "In Claude Code chats of this project, when a chat starts, when the agent finishes, at other times, \
         when the agent runs a command by one of its names, and when the agent starts one of its workflows."
    );
    let other = aere_servers::words::quoted("${OTHER}");
    assert_eq!(
        words::runs(&contents),
        [
            "Tools: https://mcp.acme.com/mcp, X-Key: ${ACME_TOKEN}",
            &format!("Tools: OTHER={other} /opt/tools/run, in app"),
            "Tools: https://${MY_HOST}/mcp",
            "SessionStart: x",
            "SessionStart: x",
            "Stop: x",
            "New: x",
            "A command called: x",
            "A workflow, in: x"
        ]
    );
    contents.skills = vec![PluginSkill {
        id: "release".into(),
        name: "release".into(),
        description: String::new(),
        path: "skills/release".into(),
    }];
    contents.commands = vec!["ship".into(), "check".into()];
    assert_eq!(words::brings(&contents), "Tools, 1 skill, and 2 commands");
    let agents = words::agents(&contents).map(|(name, has)| format!("{name}: {has}"));
    assert_eq!(
        agents[..2],
        ["Claude Code: Everything", "Codex: Tools and skills"]
    );
    let only_scripts = Contents {
        hooks: contents.hooks,
        ..Contents::default()
    };
    assert_eq!(words::brings(&only_scripts), "6 scripts");
    let others = &words::agents(&only_scripts)[1].1;
    assert_eq!(others, "Nothing: it is made for Claude Code");
}

#[test]
fn a_refusal_is_a_sentence() {
    for failure in [
        Failure::NotThere,
        Failure::TooOften,
        Failure::Busy,
        Failure::TooBig,
        Failure::Unreachable,
        Failure::Moved,
        Failure::Stopped,
    ] {
        assert!(Refusal::from(failure).0.ends_with('.'));
    }
}

#[test]
fn a_key_that_cant_be_taken_is_named() {
    let pairs = |name: &str, value: &str| [(name.to_owned(), value.to_owned())].into();
    let recipe = Recipe {
        url: Some("https://${MY_HOST}/mcp".into()),
        headers: pairs("X-Key", "${ACME_TOKEN}"),
        ..Recipe::default()
    };
    let server = PluginServer {
        name: "api".into(),
        recipe,
    };
    let mut contents = Contents {
        servers: vec![server],
        ..Contents::default()
    };
    let wish = aere_kit::Wish {
        title: "Acme key".into(),
        help: String::new(),
    };
    contents.asks.insert("ACME_TOKEN".into(), wish);
    let refuses = |host: Option<&str>, token: Option<&str>, kept: &[&str]| {
        let typed = [("MY_HOST", host), ("ACME_TOKEN", token)];
        let typed = typed.into_iter();
        let keys = typed.filter_map(|(name, value)| Some((name.to_owned(), value?.to_owned())));
        let kept: Vec<_> = kept.iter().map(|name| name.to_string()).collect();
        words::refuses(&contents, &keys.collect(), &kept)
    };
    let host = Some("acme.com");
    assert_eq!(refuses(host, Some("abc"), &[]), None);
    // One that is there already needn't be typed again.
    assert_eq!(refuses(host, None, &["ACME_TOKEN"]), None);
    assert_eq!(
        refuses(host, None, &[]).unwrap(),
        "Acme key is still empty."
    );
    assert_eq!(
        refuses(None, Some("abc"), &[]).unwrap(),
        "Paste the key for MY_HOST."
    );
    let odd = "Acme key has a line break or another hidden character in it. Paste it again.";
    assert_eq!(refuses(host, Some("a\nb"), &[]).unwrap(), odd);
    assert!(refuses(host, Some(&"a".repeat(8001)), &[]).is_some());
    // What is typed is never in what is said.
    let bad = refuses(Some("my server"), Some("abc"), &[]).unwrap();
    assert_eq!(
        bad,
        "MY_HOST isn’t an address Aere can use. Look at how its maker writes it."
    );
}
