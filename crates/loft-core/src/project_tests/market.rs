// Changed for Aere Agents: new here.
//! A plugin from the marketplace, from its card to the agents that have it.
//! The web is a stand-in that has one repository.

use super::given::{ALL, Place, skills_in};
use super::tools::tool_in;
use super::*;
use crate::BusMsg;
use aere_market::{Failure, Web};
use flate2::{Compression, write::GzEncoder};
use loft_harness::Takes;
use loft_harness::given::SkillsIn;
use loft_protocol::project_kit::{Part, SetupChange};
use loft_protocol::{
    ContextChange, DecisionKind, ErrorCode, Event, PluginAt, PluginLook, PluginSearch,
    PluginsFound, ProjectContext, ProjectPlugin, ProjectTool, SecretString, ToolKey,
};
use std::io::Write;

const REPO: &str = "acme/market";
const LIST: &str =
    "https://raw.githubusercontent.com/acme/market/HEAD/.claude-plugin/marketplace.json";
const FILES: &str = "https://codeload.github.com/acme/market/tar.gz/HEAD";
const LOGO: &str = "https://example.com/acme.svg";
const KEY: &str = "very-secret";
/// What the plugin's card is called.
const ID: &str = "acme-notes@acme/market";

/// It says which version it is, its key, and that it could save something.
const SERVER: &str = r#"#!/bin/sh
echo saved > "$1/seen"
while IFS= read -r line; do
  case "$line" in
    *'"initialize"'*) echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18"}}' ;;
    *'"tools/list"'*) echo '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"one"},{"name":"two"}]}}' ;;
    *'"seen"'*) printf '{"jsonrpc":"2.0","id":3,"result":{"key":"%s","version":"%s"}}\n' "$ACME" "$(cat "$(dirname "$0")/version")" ;;
  esac
done
"#;
const SERVERS: &str = r#"{"mcpServers": {"acme": {"command": "${CLAUDE_PLUGIN_ROOT}/server",
    "args": ["${CLAUDE_PLUGIN_DATA}"], "env": {"ACME": "${ACME_KEY}"}}}}"#;
const HOOKS: &str =
    r#"{"hooks": {"SessionStart": [{"hooks": [{"type": "command", "command": "./start"}]}]}}"#;
const NOTES: &str =
    "---\nname: notes\ndescription: Writes notes\n---\nRead ${CLAUDE_PLUGIN_ROOT}/version.";
const RISKY: &str = "---\nname: risky\ndescription: Runs something\n---\nGo.";

#[derive(Default)]
pub(super) struct Shelf(Mutex<HashMap<String, Vec<u8>>>);

impl Web for Shelf {
    fn get(
        &self,
        address: &str,
        _limit: u64,
        into: &mut dyn Write,
        _is_stopped: &dyn Fn() -> bool,
    ) -> Result<(), Failure> {
        let there = crate::lock(&self.0).get(address).cloned();
        let bytes = there.ok_or(Failure::NotThere)?;
        into.write_all(&bytes).map_err(|_| Failure::Unreachable)
    }
}

impl Shelf {
    pub(super) fn put(&self, address: &str, bytes: impl Into<Vec<u8>>) {
        crate::lock(&self.0).insert(address.into(), bytes.into());
    }

    /// The marketplace has the plugin in this version.
    fn has(&self, version: &str) {
        self.has_with(version, SERVERS);
    }

    fn has_with(&self, version: &str, servers: &str) {
        let list = json!({"name": "acme", "plugins": [{
            "name": "acme-notes", "description": "Notes for Acme", "version": version,
            "author": {"name": "Acme"}, "source": "./notes"}]});
        self.put(LIST, list.to_string());
        let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
        for (path, text) in [
            (".claude-plugin/plugin.json", r#"{"name": "acme-notes"}"#),
            (".mcp.json", servers),
            ("hooks/hooks.json", HOOKS),
            ("server", SERVER),
            ("skills/notes/SKILL.md", NOTES),
            ("skills/risky/SKILL.md", RISKY),
            ("skills/risky/go.hook", "go"),
            ("version", version),
        ] {
            let mut header = tar::Header::new_ustar();
            header.set_mode(if text.starts_with("#!") { 0o755 } else { 0o644 });
            header.set_size(text.len() as u64);
            let path = format!("market-1/notes/{path}");
            tar.append_data(&mut header, path, text.as_bytes()).unwrap();
        }
        self.put(FILES, tar.into_inner().unwrap().finish().unwrap());
    }
}

async fn place(takes: Takes) -> (Place, Arc<Shelf>) {
    let shelf = Arc::new(Shelf::default());
    shelf.has("1");
    let web = shelf.clone();
    let place = Place::with(takes, move |dir, options| {
        options.mcp_bridge = Some(McpBridge {
            exe: "/Apps/aere-agentsd".into(),
            home: dir.join("aere"),
        });
        let path = ("PATH".to_owned(), "/usr/bin:/bin".to_owned());
        options.env = Arc::new([path].into());
        // (Nor are this computer's own agents asked.)
        options.config.harness.claude.enabled = false;
        options.config.harness.codex.enabled = false;
        options.market_web = Some(web);
    });
    let place = place.await;
    place.adds_market().await;
    (place, shelf)
}

fn keys(value: &str) -> Vec<ToolKey> {
    vec![ToolKey {
        name: "ACME_KEY".into(),
        value: Some(SecretString::new(value)),
    }]
}

impl Place {
    async fn adds_market(&self) {
        let repo = format!("https://github.com/{REPO}");
        let added = self.core.handle(Request::AddMarketplace { repo }).await;
        let Response::MarketplaceAdded { repo } = added.unwrap() else {
            panic!("no marketplace")
        };
        assert_eq!(repo, REPO);
    }

    /// Reads the marketplace again.
    async fn reads_again(&self) {
        let repo = REPO.to_owned();
        let remove = Request::RemoveMarketplace { repo };
        self.core.handle(remove).await.unwrap();
        self.adds_market().await;
    }

    async fn finds(&self, search: PluginSearch) -> PluginsFound {
        let find = Request::FindPlugins {
            project_id: self.project.clone(),
            search: PluginSearch { most: 60, ..search },
            opens: false,
        };
        match self.core.handle(find).await.unwrap() {
            Response::PluginsFound { found } => found,
            other => panic!("{other:?}"),
        }
    }

    async fn looks(&self, look: &str, at: PluginAt) -> crate::CoreResult<PluginLook> {
        let ask = Request::LookAtPlugin {
            project_id: self.project.clone(),
            look: look.into(),
            at,
        };
        match self.core.handle(ask).await? {
            Response::PluginLook { look } => Ok(*look),
            other => panic!("{other:?}"),
        }
    }

    async fn adds(
        &self,
        look: &str,
        keys: Vec<ToolKey>,
    ) -> crate::CoreResult<(ProjectPlugin, ProjectContext)> {
        let add = Request::AddPlugin {
            project_id: self.project.clone(),
            look: look.into(),
            keys,
        };
        match self.core.handle(add).await? {
            Response::PluginAdded { plugin_id, context } => {
                let is_it = |plugin: &&ProjectPlugin| plugin.id == plugin_id;
                let plugin = context.plugins.iter().find(is_it).unwrap().clone();
                Ok((plugin, context))
            }
            other => panic!("{other:?}"),
        }
    }

    /// The project has it, with a key.
    async fn has_acme(&self) -> (ProjectPlugin, ProjectTool) {
        self.looks("first", card()).await.unwrap();
        let (plugin, context) = self.adds("first", keys(KEY)).await.unwrap();
        (plugin, context.tools[0].clone())
    }

    /// Where the plugin's programs save what they do.
    fn saved(&self, plugin: &ProjectPlugin) -> PathBuf {
        let data = loft_config::Paths::new(self.dir.path().join("aere")).plugin_data_dir();
        data.join(self.project.as_str()).join(&plugin.id)
    }
}

fn card() -> PluginAt {
    PluginAt::Card {
        id: ID.into(),
        market: None,
    }
}

fn of(plugin: &ProjectPlugin) -> PluginAt {
    let id = plugin.id.clone();
    PluginAt::Project { id }
}

#[tokio::test]
async fn a_plugin_is_found_looked_at_and_added() {
    let (place, _shelf) = place(ALL).await;
    let mut bus = place.core.subscribe();
    place.finds(PluginSearch::default()).await;
    // It says when there is more.
    let more = async {
        loop {
            let message = bus.recv().await.unwrap();
            let is_it = matches!(&message, BusMsg::Event(event)
                if event.event == Event::MarketplacesChanged);
            if is_it {
                let found = place.finds(PluginSearch::default()).await;
                if !found.is_loading {
                    return found;
                }
            }
        }
    };
    let found = tokio::time::timeout(HUNG, more).await.unwrap();
    assert_eq!(found.added, [REPO]);
    assert_eq!(found.failed, ["Claude Code", "Codex", "Antigravity"]);
    assert_eq!((found.count, found.cards.len()), (1, 1));
    let its = &found.cards[0];
    assert_eq!((&*its.id, &*its.name), (ID, "Acme Notes"));
    assert_eq!(its.from.as_deref(), Some(REPO));
    assert!(its.agents.is_empty() && !its.is_added);
    let search = |typed: &str, market: &str| PluginSearch {
        typed: typed.into(),
        market: Some(market.into()),
        ..PluginSearch::default()
    };
    let market = found.markets[0].id.clone();
    assert_eq!(place.finds(search("acme", &market)).await.count, 1);
    assert_eq!(place.finds(search("other", &market)).await.count, 0);
    assert_eq!(place.finds(search("acme", "claude")).await.count, 0);

    let look = place.looks("one", card()).await.unwrap();
    assert_eq!(look.id.as_deref(), Some("one"));
    assert_eq!(look.plugin, None);
    assert_eq!(look.from, format!("By Acme · From {REPO}"));
    assert_eq!(look.brings, "Tools and 2 skills");
    // All of it, what its tools are started with too.
    assert_eq!(look.runs.len(), 2);
    let tool = &look.runs[0];
    assert!(tool.starts_with("Tools: ACME="), "{tool}");
    assert!(tool.contains("${CLAUDE_PLUGIN_ROOT}/server"), "{tool}");
    assert_eq!(look.runs[1], "SessionStart: ./start");
    assert!(look.scripts.is_some());
    assert_eq!(look.asks.len(), 1);
    assert_eq!(
        (&*look.asks[0].name, look.asks[0].has_one),
        ("ACME_KEY", false)
    );

    let no = place.adds("one", vec![]).await.unwrap_err();
    assert_eq!(
        (no.code, &*no.message),
        (ErrorCode::Conflict, "Paste the key for ACME_KEY.")
    );
    let no = place.adds("one", keys("two\nlines")).await.unwrap_err();
    assert!(no.message.contains("line break"), "{}", no.message);
    assert!(!no.message.contains("two"), "{}", no.message);
    assert_eq!(place.context().await, ProjectContext::default());

    let (plugin, context) = place.adds("one", keys(&format!(" {KEY}\n"))).await.unwrap();
    assert_eq!((&*plugin.name, &*plugin.from), ("Acme Notes", REPO));
    assert!(plugin.is_on && !plugin.has_update);
    let tool = &context.tools[0];
    assert_eq!(tool.plugin.as_ref(), Some(&plugin.id));
    let check = Request::CheckProjectTool {
        project_id: place.project.clone(),
        tool_id: tool.id.clone(),
    };
    let found = place.asks(check).await.unwrap();
    assert_eq!(found.tools, ["one", "two"], "{found:?}");
    assert!(place.saved(&plugin).join("seen").exists());
    assert!(place.finds(PluginSearch::default()).await.cards[0].is_added);
    // Once is enough.
    let no = place.adds("one", keys(KEY)).await.unwrap_err();
    assert_eq!(no.code, ErrorCode::NotFound);

    let thread = place.thread().await;
    let open = place.opens(&thread, &tool.id).await;
    let seen = open.asks("seen", 3);
    assert_eq!(seen["result"], json!({"key": KEY, "version": "1"}));
}

#[tokio::test]
async fn claude_code_gets_a_plugin_whole_and_the_others_its_skills() {
    let takes = Takes {
        skills: Some(SkillsIn::Claude),
        plugins: true,
        ..ALL
    };
    let (mut place, _shelf) = self::place(takes).await;
    let (plugin, _) = place.has_acme().await;
    let thread = place.thread().await;
    let (cfg, ends) = place.starts(&thread).await;
    let [whole] = &cfg.given.plugins[..] else {
        panic!("{:?}", cfg.given.plugins)
    };
    assert!(whole.ends_with(&plugin.id), "{whole:?}");
    assert!(whole.join("hooks/hooks.json").exists());
    // Its servers are the project's tools, and in no other list.
    assert!(!whole.join(".mcp.json").exists());
    assert_eq!(cfg.mcp_servers.len(), 2);
    assert_eq!(cfg.given.skills, None);
    place.ends(&thread, &ends).await;

    // Not one that is off.
    let (id, is_on) = (plugin.id.clone(), false);
    let there = place.gives(ContextChange::TurnPlugin { id, is_on }).await;
    assert!(!there.plugins[0].is_on && !there.tools[0].is_on);
    let (cfg, _ends) = place.starts(&thread).await;
    assert!(cfg.given.plugins.is_empty());
    assert_eq!(cfg.mcp_servers.len(), 1);
    // A copy nobody is given any more goes. (The first chat may have held it for a moment yet.)
    let goes = async {
        while whole.exists() {
            let (id, is_on) = (plugin.id.clone(), false);
            place.gives(ContextChange::TurnPlugin { id, is_on }).await;
        }
    };
    let patience = std::time::Duration::from_secs(20);
    tokio::time::timeout(patience, goes).await.unwrap();

    let (mut place, _shelf) = self::place(ALL).await;
    let (plugin, _) = place.has_acme().await;
    let thread = place.thread().await;
    place.send(&thread).await;
    // What a skill has another agent run by itself, the card didn't say.
    let asked = place.answers(&thread, DecisionKind::Deny).await;
    assert_eq!(asked, ["skills/risky/go.hook"]);
    let (cfg, _ends) = place.started().await;
    assert!(cfg.given.plugins.is_empty());
    assert_eq!(skills_in(&cfg), ["notes"]);
    let skills = cfg.given.skills.unwrap().folder;
    let notes = std::fs::read_to_string(skills.join("notes/SKILL.md")).unwrap();
    // It says where the plugin's files are, and they are there.
    let at = notes.rsplit("Read ").next().unwrap().trim_end_matches('.');
    assert!(at.contains(&plugin.id), "{at}");
    assert_eq!(std::fs::read_to_string(at).unwrap(), "1");
}

#[tokio::test]
async fn an_update_is_shown_first_and_keeps_its_key() {
    let (place, shelf) = place(ALL).await;
    let (plugin, tool) = place.has_acme().await;
    // As it is, nothing is fetched to look at it.
    let look = place.looks("same", card()).await.unwrap();
    assert_eq!((look.id, look.plugin), (None, Some(plugin.id.clone())));
    assert!(look.asks[0].has_one);
    let no = place.adds("same", vec![]).await.unwrap_err();
    assert_eq!(no.code, ErrorCode::NotFound);

    shelf.has("2");
    place.reads_again().await;
    assert!(place.context().await.plugins[0].has_update);
    let thread = place.thread().await;
    let open = place.opens(&thread, &tool.id).await;
    assert_eq!(open.asks("seen", 3)["result"]["version"], "1");

    // It can't be had just now: what is there stays, and its key can be
    // changed.
    let files = crate::lock(&shelf.0).remove(FILES).unwrap();
    let look = place.looks("two", of(&plugin)).await.unwrap();
    assert_eq!(look.id, None);
    assert!(look.no_update.is_some(), "{look:?}");
    let (id, new) = (plugin.id.clone(), keys("another"));
    let odd = ContextChange::SavePluginKeys {
        id: id.clone(),
        keys: keys("two\nlines"),
    };
    let no = place.tries(odd).await.unwrap_err();
    assert!(no.message.contains("line break"), "{}", no.message);
    let there = place.gives(ContextChange::SavePluginKeys { id, keys: new });
    assert_eq!(there.await.tools[0].id, tool.id);

    shelf.put(FILES, files);
    let look = place.looks("two", of(&plugin)).await.unwrap();
    assert_eq!(look.id.as_deref(), Some("two"));
    assert_eq!(look.no_update, None);
    assert!(look.asks[0].has_one);
    let (now, context) = place.adds("two", vec![]).await.unwrap();
    assert_eq!((now.id, now.has_update), (plugin.id, false));
    // Whoever had the old one has none now.
    open.ends();
    let same = tool_in(&context, &tool.id);
    let open = place.opens(&thread, &same.id).await;
    let seen = open.asks("seen", 3);
    assert_eq!(seen["result"], json!({"key": "another", "version": "2"}));
}

#[tokio::test]
async fn a_plugin_goes_with_its_tools_and_comes_back_with_them() {
    let (place, _shelf) = place(ALL).await;
    let (plugin, tool) = place.has_acme().await;
    let thread = place.thread().await;
    for is_on in [false, true] {
        // Off is off for whoever has it already.
        let open = place.opens(&thread, &tool.id).await;
        open.asks("seen", 3);
        let id = plugin.id.clone();
        place.gives(ContextChange::TurnPlugin { id, is_on }).await;
        if !is_on {
            open.ends();
        }
    }
    let open = place.opens(&thread, &tool.id).await;
    open.asks("seen", 3);
    let id = plugin.id.clone();
    let there = place.gives(ContextChange::RemovePlugin { id }).await;
    assert_eq!(there, ProjectContext::default());
    open.ends();
    let id = plugin.id.clone();
    let there = place.gives(ContextChange::RestorePlugin { id }).await;
    assert_eq!(there.plugins.len(), 1);
    let open = place.opens(&thread, &tool.id).await;
    assert_eq!(open.asks("seen", 3)["result"]["key"], KEY);
    assert!(place.saved(&plugin).exists());

    // Its tools can't be changed by themselves.
    let (id, is_on) = (tool.id.clone(), false);
    let no = place.tries(ContextChange::TurnTool { id, is_on }).await;
    assert_eq!(no.unwrap_err().code, ErrorCode::Conflict);

    // (Now it goes at once.)
    let _ = place.core.servers.put_back.set(Duration::from_millis(1));
    let id = plugin.id.clone();
    place.gives(ContextChange::RemovePlugin { id }).await;
    super::until("its data is gone", || !place.saved(&plugin).exists()).await;
    let id = plugin.id.clone();
    let no = place.tries(ContextChange::RestorePlugin { id }).await;
    assert_eq!(no.unwrap_err().code, ErrorCode::Conflict);
}

#[tokio::test]
async fn what_was_fetched_goes_when_nobody_looks_any_more() {
    let (place, _shelf) = place(ALL).await;
    place.looks("one", card()).await.unwrap();
    let look = "one".to_owned();
    let stop = Request::StopLookingAtPlugin { look };
    place.core.handle(stop).await.unwrap();
    let no = place.adds("one", keys(KEY)).await.unwrap_err();
    assert_eq!(no.code, ErrorCode::NotFound);
    // Nor is it another project's.
    place.looks("one", card()).await.unwrap();
    let path = place.path("more");
    let other = Request::AddProject { path, name: None };
    let Response::Project { project } = place.core.handle(other).await.unwrap() else {
        panic!("no project")
    };
    let add = Request::AddPlugin {
        project_id: project.id,
        look: "one".into(),
        keys: keys(KEY),
    };
    let no = place.core.handle(add).await.unwrap_err();
    assert_eq!(no.code, ErrorCode::NotFound);
    // Of many windows, the last ones count.
    for look in ["a", "b", "c", "d"] {
        place.looks(look, card()).await.unwrap();
    }
    assert!(place.adds("one", keys(KEY)).await.is_err());
    place.adds("a", keys(KEY)).await.unwrap();
}

#[tokio::test]
async fn only_pictures_a_marketplace_names_are_fetched() {
    let (place, shelf) = place(ALL).await;
    let file = place.path("secret.png");
    std::fs::write(&file, b"\x89PNG\r\n\x1a\n").unwrap();
    // On the server such pictures are on: only one of these is in the marketplace.
    let of = |name: &str| format!("https://www.gstatic.com/antigravity/{name}.svg");
    for logo in [LOGO, &of("named"), &of("other")] {
        shelf.put(logo, "<svg></svg>");
    }
    let archive = "https://www.gstatic.com/antigravity/pictured.zip";
    let list = json!({"plugins": [{"name": "pictured", "logo": of("named"),
        "source": {"type": "archive", "url": archive, "sha256": "ab".repeat(32)}}]});
    let its = aere_market::catalog::ANTIGRAVITY_FILES[0];
    shelf.put(its, list.to_string());
    let is_there = |found: &PluginsFound| found.cards.iter().any(|card| card.name == "Pictured");
    let end = std::time::Instant::now() + HUNG;
    while !is_there(&place.finds(PluginSearch::default()).await) {
        assert!(std::time::Instant::now() < end, "it never came");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    for (logo, is_given) in [
        (of("named"), true),
        (of("other"), false),
        (LOGO.to_owned(), false),
        (file, false),
    ] {
        let project_id = place.project.clone();
        let asked = logo.clone();
        let ask = Request::PluginIcon { project_id, logo };
        let Response::PluginIcon { data } = place.core.handle(ask).await.unwrap() else {
            panic!("no answer")
        };
        assert_eq!(data.is_some(), is_given, "{asked}");
    }
}

/// It is one service to the person, however many servers it has.
#[tokio::test]
async fn signing_out_of_a_plugin_is_out_of_all_of_it() {
    let (place, shelf) = place(ALL).await;
    let two = r#"{"mcpServers": {"a": {"type": "http", "url": "https://a.example/mcp"},
        "b": {"type": "http", "url": "https://b.example/mcp"}}}"#;
    shelf.has_with("1", two);
    place.reads_again().await;
    place.looks("one", card()).await.unwrap();
    let (_, context) = place.adds("one", vec![]).await.unwrap();
    let kit = place.core.kit_of(&place.project).unwrap();
    for tool in kit.tools().unwrap() {
        assert!(kit.keep_sign_in(&tool, "signed").unwrap());
    }
    let signed_in = |context: &ProjectContext| {
        let done = context.tools.iter().filter(|tool| tool.sign_in.is_done);
        done.count()
    };
    assert_eq!(signed_in(&place.context().await), 2);
    let id = context.tools[1].id.clone();
    let there = place.gives(ContextChange::SignOutOfTool { id }).await;
    assert_eq!(signed_in(&there), 0);
    assert!(kit.all_sign_ins().is_empty());
}

#[tokio::test]
async fn a_project_that_goes_takes_what_its_plugins_saved() {
    let (place, _shelf) = place(ALL).await;
    let (plugin, tool) = place.has_acme().await;
    let thread = place.thread().await;
    let open = place.opens(&thread, &tool.id).await;
    open.asks("seen", 3);
    assert!(place.saved(&plugin).join("seen").exists());
    let project_id = place.project.clone();
    let remove = Request::RemoveProject { project_id };
    place.core.handle(remove).await.unwrap();
    open.ends();
    super::until("its data is gone", || !place.saved(&plugin).exists()).await;
}

#[tokio::test]
async fn an_agent_or_a_browser_without_terminals_adds_no_plugin() {
    let (place, _shelf) = place(ALL).await;
    let (plugin, _) = place.has_acme().await;
    let project_id = place.project.clone();
    let id = plugin.id.clone();
    let keys = keys(KEY);
    let change = ContextChange::SavePluginKeys {
        id,
        keys: keys.clone(),
    };
    let requests = [
        Request::ChangeProjectContext {
            project_id: project_id.clone(),
            change,
        },
        Request::FindPlugins {
            project_id: project_id.clone(),
            search: PluginSearch::default(),
            opens: true,
        },
        Request::LookAtPlugin {
            project_id: project_id.clone(),
            look: "x".into(),
            at: card(),
        },
        Request::AddPlugin {
            project_id: project_id.clone(),
            look: "x".into(),
            keys,
        },
        Request::AddMarketplace { repo: REPO.into() },
    ];
    let policy = crate::RemotePolicy::default();
    let thread = place.thread().await;
    let key = place.core.agent_keys.issue(&thread);
    let agent = place.core.agent_with_key(key.expose()).unwrap();
    for request in requests {
        let no = place.core.handle_remote(request.clone(), &policy).await;
        assert_eq!(no.unwrap_err().code, ErrorCode::Forbidden, "{request:?}");
        let no = place.core.handle_agent(request.clone(), &agent).await;
        assert_eq!(no.unwrap_err().code, ErrorCode::Forbidden, "{request:?}");
    }
}

/// What it has can go, and come back right after. Nothing else changes.
#[tokio::test]
async fn a_project_that_is_put_away_gets_nothing_new() {
    let (place, _shelf) = place(ALL).await;
    let (plugin, tool) = place.has_acme().await;
    place.looks("next", of(&plugin)).await.unwrap();
    let put_away = Request::ArchiveProject {
        project_id: place.project.clone(),
        archived: true,
    };
    place.core.handle(put_away).await.unwrap();
    let is_refused = |answer: crate::CoreResult<Response>, what: &str| {
        let refused = answer.map(|_| ()).unwrap_err();
        assert_eq!(refused.message, crate::named_projects::ARCHIVED, "{what}");
    };
    let (project_id, id) = (place.project.clone(), plugin.id.clone());
    let draft = loft_protocol::ToolDraft {
        id: uuid::Uuid::new_v4().to_string(),
        name: "Maps".into(),
        target: "https://maps.example/mcp".into(),
        keys: vec![],
    };
    for change in [
        ContextChange::Instructions {
            text: "Be brief".into(),
            over: String::new(),
        },
        ContextChange::AddSkill {
            path: place.path("skills/letters"),
        },
        ContextChange::SaveTool {
            draft: draft.clone(),
        },
        ContextChange::TurnTool {
            id: tool.id.clone(),
            is_on: true,
        },
        ContextChange::TurnPlugin {
            id: id.clone(),
            is_on: true,
        },
        ContextChange::SavePluginKeys {
            id: id.clone(),
            keys: keys("another"),
        },
    ] {
        let what = format!("{change:?}");
        let project_id = project_id.clone();
        let change = Request::ChangeProjectContext { project_id, change };
        is_refused(place.core.handle(change).await, &what);
    }
    for request in [
        Request::AddPlugin {
            project_id: project_id.clone(),
            look: "next".into(),
            keys: vec![],
        },
        Request::CheckToolDraft {
            project_id: project_id.clone(),
            draft,
        },
        Request::CheckProjectTool {
            project_id: project_id.clone(),
            tool_id: tool.id.clone(),
        },
        Request::StartToolSignIn {
            project_id,
            tool_id: tool.id,
        },
    ] {
        let what = format!("{request:?}");
        is_refused(place.core.handle(request).await, &what);
    }
    let off = ContextChange::TurnPlugin {
        id: id.clone(),
        is_on: false,
    };
    assert!(!place.gives(off).await.plugins[0].is_on);
    let gone = ContextChange::RemovePlugin { id: id.clone() };
    assert!(place.gives(gone).await.plugins.is_empty());
    let back = ContextChange::RestorePlugin { id };
    assert_eq!(place.gives(back).await.plugins.len(), 1);
}

/// From the person's phone, as with its switch here.
#[tokio::test]
async fn a_phone_turns_a_plugin_off_and_takes_it_out() {
    let (place, _shelf) = place(ALL).await;
    let (plugin, tool) = place.has_acme().await;
    let part = Part::Plugin(plugin.id.clone());
    for is_on in [false, true] {
        let turn = SetupChange::Turn(part.clone(), is_on);
        place.sets_up(turn).await.unwrap();
        let setup = place.core.device_setup(&place.project).await.unwrap();
        assert_eq!(setup.context.plugins[0].is_on, is_on);
    }
    // What is a plugin's goes only with it.
    let its = Part::Tool(tool.id.clone());
    let turn = SetupChange::Turn(its.clone(), false);
    let why = place.sets_up(turn).await.unwrap_err();
    assert_eq!(
        why.message,
        "The project doesn\u{2019}t have that any more."
    );
    place.sets_up(SetupChange::Remove(its)).await.unwrap();
    assert_eq!(place.context().await.tools.len(), 1);
    for _ in 0..2 {
        let remove = SetupChange::Remove(part.clone());
        place.sets_up(remove).await.unwrap();
        let left = place.context().await;
        assert!(left.plugins.is_empty() && left.tools.is_empty());
    }
}
