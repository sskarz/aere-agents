// Changed for Aere Agents: new here.
//! What agents have for all of their chats, and what the person changes of
//! it. The agents are stand-ins with a folder and a memory, the web has one
//! repository.

use super::given::{ALL, Place};
use super::market::Shelf;
use super::*;
use flate2::{Compression, write::GzEncoder};
use loft_harness::Takes;
use loft_harness::own::{OwnServer, Runs};
use loft_harness::plugins::{Pick, Places, Plugins, SaidOf, Setup, SkillAt, Thing};
use loft_protocol::agent_rows::{Group, RowChange};
use loft_protocol::project_kit::SetupChange;
use loft_protocol::{
    AgentBrings, AgentChange, AgentChanged, AgentHas, AgentInside, AgentItem, AgentPhase,
    AgentPlugin, AgentPluginAt, AgentPluginPage, AgentRead, ContextChange, ErrorCode, ExtraKind,
    LeftOut, ServerFrom, ServerState,
};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

const REPO: &str = "anthropics/claude-plugins-official";
const ID: &str = "tidy@claude-plugins-official";
/// The first needs the other.
const NEEDS: [(&str, &str); 2] = [(ID, "other@acme"), ("other@acme", "deep@acme")];

#[derive(Default)]
struct Has {
    plugins: Vec<AgentPlugin>,
    servers: Vec<OwnServer>,
    off: BTreeSet<String>,
    skills_off: BTreeSet<PathBuf>,
    said: Vec<SaidOf>,
    /// Why it refuses the next change.
    refuses: Option<String>,
    /// What comes with the plugin that is installed next, instead of what
    /// the marketplace has.
    brings: Option<String>,
    /// Another plugin that comes with that one.
    also: Vec<AgentPlugin>,
    /// What it takes over from another agent.
    brought: Vec<AgentPlugin>,
    /// Happens while they come, or once a plugin is there.
    meanwhile: Option<Box<dyn FnOnce() + Send>>,
    /// Why it says that it couldn't, though it has done it.
    fails_after: Option<String>,
    /// Why it refuses what comes after that.
    then_refuses: Option<String>,
    /// It can't say what it has, once: after that, and now.
    is_mute_after: bool,
    is_mute: bool,
    is_gone: bool,
}

#[derive(Default)]
struct Its {
    has: Mutex<Has>,
    /// How often it was read, and its servers were asked.
    reads: AtomicUsize,
    asks: AtomicUsize,
    /// Somebody reads or changes it.
    is_busy: AtomicBool,
    is_slow: AtomicBool,
    /// Whoever reads or changes it waits until this is over.
    is_held: AtomicBool,
    log: Mutex<Vec<String>>,
}

/// An agent whose files are in a folder of its own.
#[derive(Clone)]
struct Owner {
    id: &'static str,
    home: Arc<tempfile::TempDir>,
    its: Arc<Its>,
}

/// Two at once would write the same settings.
struct Alone<'a>(&'a AtomicBool);

impl Drop for Alone<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl Owner {
    fn new(id: &'static str) -> Self {
        let home = Arc::new(tempfile::tempdir().unwrap());
        let its = Arc::default();
        Self { id, home, its }
    }

    fn has(&self) -> std::sync::MutexGuard<'_, Has> {
        self.its.has.lock().unwrap()
    }

    fn alone(&self) -> Alone<'_> {
        let was = self.its.is_busy.swap(true, Ordering::SeqCst);
        assert!(!was, "two things at once");
        if self.its.is_slow.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(30));
        }
        while self.its.is_held.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(1));
        }
        Alone(&self.its.is_busy)
    }

    /// A change, unless it refuses.
    fn changes(&self, what: String) -> anyhow::Result<Alone<'_>> {
        let alone = self.alone();
        self.its.log.lock().unwrap().push(what);
        match self.has().refuses.take() {
            Some(why) => anyhow::bail!(why),
            None => Ok(alone),
        }
    }

    /// What there is to a plugin that is there by now.
    fn ends(&self) -> anyhow::Result<()> {
        let mut has = self.has();
        let also = std::mem::take(&mut has.also);
        has.plugins.extend(also);
        has.refuses = has.then_refuses.take();
        has.is_mute = std::mem::take(&mut has.is_mute_after);
        match has.fails_after.take() {
            Some(why) => anyhow::bail!(why),
            None => Ok(()),
        }
    }

    fn log(&self) -> Vec<String> {
        std::mem::take(&mut self.its.log.lock().unwrap())
    }

    fn write(&self, path: &str, text: &str) -> PathBuf {
        let file = self.home.path().join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, text).unwrap();
        file
    }

    fn skill(&self, name: &str) -> PathBuf {
        let text = format!("---\nname: {name}\ndescription: About {name}\n---\nDo it.\n");
        let file = self.write(&format!("skills/{name}/SKILL.md"), &text);
        file.parent().unwrap().to_owned()
    }

    /// Its copy of a plugin, with `hooks`.
    fn fetched(&self, version: &str, hooks: &str) -> String {
        let folder = format!("cache/{version}");
        let manifest = r#"{"name": "tidy", "description": "Tidies up"}"#;
        self.write(&format!("{folder}/.claude-plugin/plugin.json"), manifest);
        self.write(&format!("{folder}/skills/tidy/SKILL.md"), SKILL);
        self.write(&format!("{folder}/hooks/hooks.json"), hooks);
        self.home.path().join(folder).to_string_lossy().into_owned()
    }
}

const SKILL: &str = "---\nname: tidy\ndescription: Tidies\n---\nTidy.";
const NO_HOOKS: &str = r#"{"hooks": {}}"#;
const HOOKS: &str =
    r#"{"hooks": {"SessionStart": [{"hooks": [{"type": "command", "command": "./start"}]}]}}"#;

impl Harness for Owner {
    fn id(&self) -> HarnessId {
        HarnessId(self.id.into())
    }

    fn capabilities(&self) -> Capabilities {
        Default::default()
    }

    fn takes(&self) -> Takes {
        Takes {
            without: self.id != HarnessId::ANTIGRAVITY,
            ..Default::default()
        }
    }

    fn open_session(&self, _: SessionConfig) -> anyhow::Result<SessionHandle> {
        anyhow::bail!("It has no chats.")
    }

    fn own_servers(
        &self,
        _: &HashMap<String, String>,
        _: Option<PathBuf>,
    ) -> anyhow::Result<Option<Vec<OwnServer>>> {
        Ok(Some(self.has().servers.clone()))
    }

    fn add_own_server(
        &self,
        _: &HashMap<String, String>,
        _: Option<PathBuf>,
        server: &OwnServer,
    ) -> anyhow::Result<()> {
        let _alone = self.changes(format!("add server {}", server.name))?;
        self.has().servers.push(server.clone());
        Ok(())
    }

    fn remove_own_server(
        &self,
        _: &HashMap<String, String>,
        _: Option<PathBuf>,
        server: &OwnServer,
    ) -> anyhow::Result<()> {
        let _alone = self.changes(format!("remove server {}", server.name))?;
        self.has().servers.retain(|one| one.name != server.name);
        Ok(())
    }

    fn plugins(
        &self,
        _: &Arc<HashMap<String, String>>,
        _: Option<PathBuf>,
        _: &Path,
    ) -> Option<Box<dyn Plugins>> {
        (!self.has().is_gone).then(|| Box::new(self.clone()) as Box<dyn Plugins>)
    }
}

impl Plugins for Owner {
    fn places(&self) -> Places {
        let home = self.home.path();
        Places {
            skills: vec![home.join("skills")],
            commands: vec![home.join("commands")],
            helpers: vec![(home.join("agents"), None)],
            instructions: home.join("CLAUDE.md"),
            own_plugins: (self.id == HarnessId::OPENCODE).then(|| home.join("own/plugins")),
        }
    }

    fn setup(&self, _: &[SkillAt]) -> anyhow::Result<Setup> {
        let _alone = self.alone();
        self.its.reads.fetch_add(1, Ordering::SeqCst);
        let mut has = self.has();
        anyhow::ensure!(!std::mem::take(&mut has.is_mute), "It says nothing.");
        Ok(Setup {
            plugins: has.plugins.clone(),
            servers_off: has.off.clone(),
            skills_off: has.skills_off.clone(),
            apps: Vec::new(),
        })
    }

    fn ask_servers(&self) -> anyhow::Result<Option<Vec<SaidOf>>> {
        self.its.asks.fetch_add(1, Ordering::SeqCst);
        Ok(Some(self.has().said.clone()))
    }

    fn turn(&self, thing: Thing, is_on: bool) -> anyhow::Result<()> {
        let _alone = self.changes(thing.turned(is_on))?;
        let mut has = self.has();
        match thing {
            // (Claude Code keeps what another one needs.)
            Thing::Plugin(plugin)
                if !is_on
                    && has
                        .plugins
                        .iter()
                        .any(|one| one.is_on && NEEDS.contains(&(&*one.id, &*plugin.id))) =>
            {
                anyhow::bail!("another one needs it");
            }
            Thing::Plugin(plugin) => {
                let mut plugins = has.plugins.iter_mut();
                plugins.find(|one| one.id == plugin.id).unwrap().is_on = is_on;
            }
            Thing::Server(name) if is_on => drop(has.off.remove(name)),
            Thing::Server(name) => drop(has.off.insert(name.into())),
            Thing::Skill(skill) if is_on => drop(has.skills_off.remove(&skill.folder)),
            Thing::Skill(skill) => drop(has.skills_off.insert(skill.folder.clone())),
            Thing::App(..) => anyhow::bail!("It has none."),
        }
        Ok(())
    }

    fn install(&self, pick: &Pick) -> anyhow::Result<()> {
        let _alone = self.changes(format!("install {}", pick.id))?;
        let hooks = self.has().brings.take();
        let folder = match &pick.folder {
            Some(folder) => {
                assert!(folder.join("skills/tidy/SKILL.md").is_file());
                folder.to_string_lossy().into_owned()
            }
            None => self.fetched("1.0", hooks.as_deref().unwrap_or(HOOKS)),
        };
        let (slug, marketplace) = pick.id.split_once('@').unwrap_or((&pick.id, ""));
        self.has().plugins.push(AgentPlugin {
            id: pick.id.clone(),
            slug: slug.into(),
            marketplace: (!marketplace.is_empty()).then(|| marketplace.into()),
            version: Some("1.0".into()),
            is_on: true,
            folder: Some(folder),
            ..Default::default()
        });
        let meanwhile = self.has().meanwhile.take();
        if let Some(meanwhile) = meanwhile {
            meanwhile();
        }
        self.ends()
    }

    fn update(&self, plugin: &AgentPlugin, to: &Pick) -> anyhow::Result<()> {
        let _alone = self.changes(format!("update {} to {}", plugin.id, to.id))?;
        let hooks = self.has().brings.take();
        let folder = self.fetched("2.0", hooks.as_deref().unwrap_or(HOOKS));
        let mut has = self.has();
        let one = has.plugins.iter_mut().find(|one| one.id == plugin.id);
        let one = one.unwrap();
        (one.version, one.folder) = (Some("2.0".into()), Some(folder));
        drop(has);
        self.ends()
    }

    fn remove(&self, plugin: &AgentPlugin) -> anyhow::Result<()> {
        let _alone = self.changes(format!("remove {}", plugin.id))?;
        self.has().plugins.retain(|one| one.id != plugin.id);
        Ok(())
    }

    fn bring_over(&self) -> anyhow::Result<(Vec<AgentPlugin>, anyhow::Result<()>)> {
        let _alone = self.changes("bring over".into())?;
        let mut has = self.has();
        let (came, meanwhile) = (std::mem::take(&mut has.brought), has.meanwhile.take());
        has.plugins.extend(came.clone());
        drop(has);
        if let Some(meanwhile) = meanwhile {
            meanwhile();
        }
        Ok((came, self.ends()))
    }

    fn sign_in(&self, server: &str, _: &dyn Fn() -> bool) -> anyhow::Result<()> {
        self.its
            .log
            .lock()
            .unwrap()
            .push(format!("sign in to {server}"));
        let mut has = self.has();
        for one in has.said.iter_mut().filter(|one| one.name == server) {
            one.state = ServerState::Connected;
        }
        Ok(())
    }
}

/// The marketplace has the plugin in this version, which runs `hooks`.
fn sells(shelf: &Shelf, version: &str, hooks: &str) {
    sells_with(shelf, version, hooks, json!({}));
}

/// `more`: what the marketplace itself says is in it.
fn sells_with(shelf: &Shelf, version: &str, hooks: &str, more: Value) {
    let mut entry = json!({
        "name": "tidy", "description": "Tidies up", "version": version,
        "author": {"name": "Acme"}, "source": "./tidy"});
    entry
        .as_object_mut()
        .unwrap()
        .extend(more.as_object().unwrap().clone());
    let list = json!({"name": "claude-plugins-official", "plugins": [entry]});
    let at =
        format!("https://raw.githubusercontent.com/{REPO}/HEAD/.claude-plugin/marketplace.json");
    shelf.put(&at, list.to_string());
    let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    for (path, text) in [
        (".claude-plugin/plugin.json", r#"{"name": "tidy"}"#),
        ("skills/tidy/SKILL.md", SKILL),
        ("hooks/hooks.json", hooks),
    ] {
        let mut header = tar::Header::new_ustar();
        header.set_mode(0o644);
        header.set_size(text.len() as u64);
        let path = format!("market-1/tidy/{path}");
        tar.append_data(&mut header, path, text.as_bytes()).unwrap();
    }
    let files = format!("https://codeload.github.com/{REPO}/tar.gz/HEAD");
    shelf.put(&files, tar.into_inner().unwrap().finish().unwrap());
}

async fn place(owners: &[&Owner]) -> (Place, Arc<Shelf>) {
    let shelf = Arc::new(Shelf::default());
    let web = shelf.clone();
    let agents = owners
        .iter()
        .map(|one| Arc::new((*one).clone()) as Arc<dyn Harness>);
    let place = Place::among(ALL, agents.collect(), move |dir, options| {
        let data = dir.join("data").to_string_lossy().into_owned();
        let env = [
            ("PATH", "/usr/bin:/bin".to_owned()),
            ("XDG_DATA_HOME", data),
        ];
        options.env = Arc::new(env.map(|(name, value)| (name.to_owned(), value)).into());
        options.market_web = Some(web);
    });
    let place = place.await;
    // (The engine makes it when it starts.)
    let private = place.core.opts().paths.as_ref().unwrap().private_dir();
    std::fs::create_dir_all(private).unwrap();
    (place, shelf)
}

fn id(agent: &str) -> HarnessId {
    HarnessId(agent.into())
}

fn claude() -> HarnessId {
    id(HarnessId::CLAUDE)
}

impl Place {
    async fn looks_at(&self, agent: &HarnessId, read: AgentRead) -> AgentHas {
        let agent = agent.clone();
        match self.core.handle(Request::LookAtAgent { agent, read }).await {
            Ok(Response::AgentHas { has }) => *has,
            other => panic!("{other:?}"),
        }
    }

    /// Until what is shown is `right`.
    async fn sees(&self, agent: &HarnessId, right: impl Fn(&AgentHas) -> bool) -> AgentHas {
        let look = async {
            loop {
                let has = self.looks_at(agent, AgentRead::No).await;
                if right(&has) {
                    return has;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        match tokio::time::timeout(HUNG, look).await {
            Ok(has) => has,
            Err(_) => panic!("{:#?}", self.looks_at(agent, AgentRead::No).await),
        }
    }

    async fn reads(&self, agent: &HarnessId) -> AgentHas {
        self.looks_at(agent, AgentRead::Again).await;
        self.sees(agent, |has| has.phase == AgentPhase::Ready).await
    }

    async fn does(&self, agent: &HarnessId, change: AgentChange) -> Result<AgentChanged, String> {
        let agent = agent.clone();
        match self
            .core
            .handle(Request::ChangeAgent { agent, change })
            .await
        {
            Ok(Response::AgentChanged { done }) => Ok(done),
            Err(err) => Err(err.message),
            other => panic!("{other:?}"),
        }
    }

    async fn page(&self, right: impl Fn(&AgentPluginPage) -> bool) -> AgentPluginPage {
        let look = async {
            loop {
                let ask = Request::AgentPluginPage { look: "a".into() };
                match self.core.handle(ask).await.unwrap() {
                    Response::AgentPluginPage { page } if right(&page) => return *page,
                    Response::AgentPluginPage { .. } => {}
                    other => panic!("{other:?}"),
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::time::timeout(HUNG, look).await.unwrap()
    }

    async fn opens_page(&self, at: AgentPluginAt) {
        let open = Request::OpenAgentPlugin {
            look: "a".into(),
            at,
        };
        // (The marketplaces are read by themselves.)
        let opens = async {
            while let Err(err) = self.core.handle(open.clone()).await {
                assert_eq!(err.code, ErrorCode::NotFound, "{}", err.message);
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::time::timeout(HUNG, opens).await.unwrap();
    }
}

fn server(name: &str) -> OwnServer {
    OwnServer {
        name: name.into(),
        is_on: true,
        runs: Runs::Program(vec!["run".into(), "secret-in-an-argument".into()]),
        keys: [("KEY".to_owned(), "secret-key".to_owned())].into(),
        obstacle: None,
    }
}

fn said_of(name: &str, from: Option<ServerFrom>, state: ServerState) -> SaidOf {
    SaidOf {
        name: name.into(),
        is_remote: from == Some(ServerFrom::Account),
        from,
        state,
    }
}

fn is_ready(page: &AgentPluginPage) -> bool {
    page.uses
        .iter()
        .any(|one| one.inside == Some(AgentInside::Ready))
}

fn card() -> AgentPluginAt {
    AgentPluginAt::Card {
        id: "tidy".into(),
        agent: None,
    }
}

#[tokio::test]
async fn an_agent_is_read_when_the_person_looks_and_no_secret_is_told() {
    let owner = Owner::new(HarnessId::CLAUDE);
    owner.skill("letters");
    owner.skill("aere-projects");
    owner.write("commands/ship.md", "---\ndescription: Ships it\n---\nGo.");
    owner.write("agents/reader.md", "---\nname: Reader\n---\nRead.");
    owner.write("CLAUDE.md", "# Be brief\nAnd kind.");
    let folder = owner.fetched("1.0", NO_HOOKS);
    let mcp = r#"{"mcpServers": {"tasks": {"command": "x"}}}"#;
    owner.write("cache/1.0/.mcp.json", mcp);
    {
        let mut has = owner.has();
        has.plugins.push(AgentPlugin {
            id: ID.into(),
            slug: "tidy".into(),
            is_on: true,
            folder: Some(folder),
            ..Default::default()
        });
        has.servers = vec![server("files"), server("notes-db")];
        has.off = ["claude.ai Slack".to_owned(), "notes-db".to_owned()].into();
        has.said = vec![
            said_of(
                "claude.ai Gmail",
                Some(ServerFrom::Account),
                ServerState::Connected,
            ),
            said_of("tasks", None, ServerState::NeedsSignIn),
            said_of("files", Some(ServerFrom::Settings), ServerState::Connected),
            said_of(
                "agentloft",
                Some(ServerFrom::Settings),
                ServerState::Connected,
            ),
        ];
    }
    let (place, _shelf) = place(&[&owner]).await;
    let agent = claude();
    // Nobody looked yet.
    assert_eq!(
        place.looks_at(&agent, AgentRead::No).await.phase,
        AgentPhase::Idle
    );
    assert_eq!(owner.its.reads.load(Ordering::SeqCst), 0);

    place.reads(&agent).await;
    let has = place.sees(&agent, |has| has.servers.len() == 4).await;
    let servers = has.servers.iter();
    let servers: Vec<_> = servers
        .map(|one| (&*one.title, one.is_on, one.is_own))
        .collect();
    let right = [
        ("Files", true, true),
        ("Notes DB", false, true),
        ("Gmail", true, false),
        ("Slack", false, false),
    ];
    assert_eq!(servers, right);
    assert_eq!(has.servers[0].state, ServerState::Connected);
    let plugin = &has.plugins[0];
    assert_eq!((&*plugin.title, &*plugin.summary), ("Tidy", "Tidies up"));
    assert!(plugin.needs_sign_in);
    let skills: Vec<_> = has
        .skills
        .iter()
        .map(|one| (&*one.name, one.is_on))
        .collect();
    assert_eq!(skills, [("letters", Some(true))]);
    let extras = has.extras.iter();
    let extras: Vec<_> = extras
        .map(|one| (one.kind, &*one.name, &*one.line))
        .collect();
    let right = [
        (ExtraKind::Command, "/ship", "Ships it"),
        (ExtraKind::Helper, "Reader", ""),
        (ExtraKind::Instructions, "Instructions", "Be brief"),
    ];
    assert_eq!(extras, right);
    let part = has.part(&AgentItem::Server {
        name: "files".into(),
    });
    assert_eq!(part, Some(&LeftOut::of_servers(["files"])));
    let told = serde_json::to_string(&has).unwrap();
    assert!(!told.contains("secret"), "{told}");

    // A sign-in is over once the server says so itself.
    let item = AgentItem::Plugin { id: ID.into() };
    let sign_in = Request::SignInForAgent {
        agent: agent.clone(),
        item,
    };
    place.core.handle(sign_in).await.unwrap();
    assert_eq!(owner.log(), ["sign in to tasks"]);
    let has = place.looks_at(&agent, AgentRead::No).await;
    assert!(!has.plugins[0].needs_sign_in && has.signing_in.is_empty());

    // One that is gone from its settings isn't shown for what was said of it.
    owner.has().servers.remove(0);
    place.looks_at(&agent, AgentRead::Again).await;
    let is_gone = |has: &AgentHas| has.servers.iter().all(|one| one.name != "files");
    place.sees(&agent, is_gone).await;

    // One that isn't here is looked for, and one that nobody knows isn't.
    let others = place
        .looks_at(&id(HarnessId::CODEX), AgentRead::Again)
        .await;
    assert!(matches!(
        others.phase,
        AgentPhase::Loading | AgentPhase::Missing
    ));
    place
        .sees(&id(HarnessId::CODEX), |has| {
            has.phase == AgentPhase::Missing
        })
        .await;
    let none = Request::LookAtAgent {
        agent: id("nobody"),
        read: AgentRead::No,
    };
    assert_eq!(
        place.core.handle(none).await.unwrap_err().code,
        ErrorCode::NotFound
    );
}

#[tokio::test]
async fn a_glance_doesn_t_start_the_servers_again() {
    let owner = Owner::new(HarnessId::CLAUDE);
    let (place, _shelf) = place(&[&owner]).await;
    let agent = claude();
    let count = |of: &AtomicUsize| of.load(Ordering::SeqCst);
    // Nothing but Claude Code itself knows its account's connectors.
    place.looks_at(&agent, AgentRead::Lately).await;
    place.sees(&agent, |_| count(&owner.its.asks) == 1).await;
    for _ in 0..3 {
        place.looks_at(&agent, AgentRead::Lately).await;
        place.looks_at(&agent, AgentRead::Once).await;
    }
    // (Whatever that had begun, this comes after it.)
    let item = AgentItem::Server {
        name: "none".into(),
    };
    let turn = AgentChange::Turn { item, is_on: false };
    let why = place.does(&agent, turn).await.unwrap_err();
    assert_eq!(why, "It isn’t there any more.");
    assert_eq!(count(&owner.its.reads), 2);
}

#[tokio::test]
async fn switches_move_at_once_and_one_after_another() {
    let owner = Owner::new(HarnessId::CLAUDE);
    let folder = owner.skill("letters").to_string_lossy().into_owned();
    owner.has().servers = vec![server("files")];
    let (place, _shelf) = place(&[&owner]).await;
    let agent = claude();
    place.reads(&agent).await;

    let file = AgentItem::Server {
        name: "files".into(),
    };
    let turn = |item: &AgentItem, is_on| AgentChange::Turn {
        item: item.clone(),
        is_on,
    };
    owner.has().refuses = Some("Claude Code couldn’t turn files off: no.".into());
    owner.its.is_held.store(true, Ordering::SeqCst);
    let looks = async {
        let is_off = |has: &AgentHas| has.servers.iter().any(|one| !one.is_on);
        place.sees(&agent, is_off).await;
        assert!(place.core.is_busy(), "the engine isn't to end now");
        owner.its.is_held.store(false, Ordering::SeqCst);
    };
    let (refused, _) = tokio::join!(place.does(&agent, turn(&file, false)), looks);
    assert_eq!(
        refused.unwrap_err(),
        "Claude Code couldn’t turn files off: no."
    );
    // As it really is, by the time that is said.
    let has = place.looks_at(&agent, AgentRead::No).await;
    assert!(has.servers[0].is_on && !place.core.is_busy());

    // All at once; two of them for the same one.
    owner.its.is_slow.store(true, Ordering::SeqCst);
    let skill = AgentItem::Skill { folder };
    owner.log();
    let all = tokio::join!(
        place.does(&agent, turn(&file, false)),
        place.does(&agent, turn(&skill, false)),
        place.does(&agent, turn(&file, true)),
        place.looks_at(&agent, AgentRead::Again),
    );
    assert!(all.0.is_ok() && all.1.is_ok() && all.2.is_ok());
    let has = place.looks_at(&agent, AgentRead::No).await;
    assert_eq!(
        (has.servers[0].is_on, has.skills[0].is_on),
        (true, Some(false))
    );
    assert_eq!(owner.log().len(), 3);
    // (What was read once more may still go on.)
    let turns = place.does(&agent, turn(&skill, true)).await;
    assert!(turns.is_ok());
}

#[cfg(not(target_os = "macos"))]
#[tokio::test]
async fn a_removed_skill_is_in_the_trash_and_comes_back() {
    let owner = Owner::new(HarnessId::CLAUDE);
    let folder = owner.skill("letters");
    let command = owner.write("commands/ship.md", "Go.");
    owner.write("CLAUDE.md", "Be brief");
    let (place, _shelf) = place(&[&owner]).await;
    let agent = claude();
    place.reads(&agent).await;
    let trash = place.dir.path().join("data/Trash/files");
    let remove = |item| AgentChange::Remove { item };

    let item = AgentItem::Skill {
        folder: folder.to_string_lossy().into_owned(),
    };
    let done = place.does(&agent, remove(item.clone())).await.unwrap();
    assert!(!folder.exists() && trash.join("letters/SKILL.md").is_file());
    let has = place.looks_at(&agent, AgentRead::No).await;
    assert!(has.skills.is_empty());
    assert!(place.does(&agent, remove(item)).await.is_err());
    let trashed = done.trashed.unwrap();
    let back = || AgentChange::PutBack {
        trashed: trashed.clone(),
    };
    place.does(&agent, back()).await.unwrap();
    assert!(folder.join("SKILL.md").is_file());
    let has = place.looks_at(&agent, AgentRead::No).await;
    assert_eq!(has.skills.len(), 1);
    assert!(place.does(&agent, back()).await.is_err());

    let file = |path: PathBuf| AgentItem::File {
        path: path.to_string_lossy().into_owned(),
    };
    place
        .does(&agent, remove(file(command.clone())))
        .await
        .unwrap();
    assert!(!command.exists());
    // Nothing but what it listed, whoever names it.
    let instructions = owner.home.path().join("CLAUDE.md");
    let other = place.dir.path().join("db.sqlite");
    for path in [instructions, other] {
        assert!(
            place
                .does(&agent, remove(file(path.clone())))
                .await
                .is_err()
        );
        assert!(path.exists());
    }
    let work = AgentItem::Skill {
        folder: place.dir.path().join("work").to_string_lossy().into_owned(),
    };
    assert!(place.does(&agent, remove(work)).await.is_err());
}

#[tokio::test]
async fn one_s_own_server_and_skill_are_added() {
    let owner = Owner::new(HarnessId::CLAUDE);
    let (place, _shelf) = place(&[&owner]).await;
    let agent = claude();
    place.reads(&agent).await;
    let add = |name: &str, target: &str| AgentChange::AddServer {
        name: name.into(),
        target: target.into(),
    };
    for (name, target, why) in [
        (" ", "run", "Give it a name."),
        (
            "a b",
            "run",
            "Use letters, numbers, dashes, dots or underscores in the name.",
        ),
        (
            "--x",
            "run",
            "Use letters, numbers, dashes, dots or underscores in the name.",
        ),
        ("x", "  ", "Type the command it runs, or its address."),
        (
            "x",
            "https://a.example/ b",
            "An address has no spaces in it.",
        ),
        (
            "agentloft",
            "run",
            "There’s already a server called agentloft.",
        ),
    ] {
        assert_eq!(
            place.does(&agent, add(name, target)).await.unwrap_err(),
            why
        );
    }
    assert!(owner.log().is_empty());
    place
        .does(&agent, add(" files ", "run 'one arg' two"))
        .await
        .unwrap();
    place
        .does(&agent, add("web", "HTTPS://example.com/mcp"))
        .await
        .unwrap();
    let words = ["run", "one arg", "two"].map(str::to_owned).to_vec();
    assert!(owner.has().servers[0].runs == Runs::Program(words));
    assert!(matches!(&owner.has().servers[1].runs, Runs::Web(_)));
    let twice = place.does(&agent, add("files", "run")).await.unwrap_err();
    assert_eq!(twice, "There’s already a server called files.");
    let remove = AgentChange::Remove {
        item: AgentItem::Server {
            name: "files".into(),
        },
    };
    place.does(&agent, remove).await.unwrap();
    assert_eq!(owner.has().servers.len(), 1);

    let picked = place.dir.path().join("skills/maths");
    let skill = |path: PathBuf| AgentChange::AddSkill {
        path: path.to_string_lossy().into_owned(),
    };
    place
        .does(&agent, skill(picked.join("SKILL.md")))
        .await
        .unwrap();
    assert!(owner.home.path().join("skills/maths/SKILL.md").is_file());
    assert!(picked.join("SKILL.md").is_file());
    let twice = place.does(&agent, skill(picked)).await.unwrap_err();
    assert_eq!(twice, "There’s already a skill called maths there.");
    let none = place
        .does(&agent, skill(place.dir.path().join("work")))
        .await;
    assert_eq!(
        none.unwrap_err(),
        "work has no SKILL.md, so it isn’t a skill. Pick the folder that holds SKILL.md."
    );
}

#[tokio::test]
async fn a_plugin_is_looked_at_before_it_is_added_and_after() {
    let owner = Owner::new(HarnessId::CLAUDE);
    let (place, shelf) = place(&[&owner]).await;
    sells(&shelf, "1.0", HOOKS);
    let agent = claude();
    let find = || Request::FindAgentPlugins {
        agent: claude(),
        typed: String::new(),
        most: 60,
        opens: false,
    };
    let find = async || {
        let look = async {
            loop {
                match place.core.handle(find()).await.unwrap() {
                    Response::PluginsFound { found } if !found.cards.is_empty() => return found,
                    _ => tokio::time::sleep(Duration::from_millis(5)).await,
                }
            }
        };
        tokio::time::timeout(HUNG, look).await.unwrap()
    };
    let found = find().await;
    assert_eq!(
        (&*found.cards[0].id, found.cards[0].is_added),
        ("tidy", false)
    );

    place.opens_page(card()).await;
    let page = place.page(is_ready).await;
    assert_eq!(
        (&*page.name, &*page.from),
        ("Tidy", "By Acme · From Claude Code")
    );
    let one = page.uses.iter().find(|one| one.agent == agent).unwrap();
    assert!(one.is_offered && one.plugin.is_none());
    assert_eq!(page.inside.len(), 1);
    assert!(page.inside[0].times.is_some() && !page.inside[0].runs.is_empty());

    // Only what was looked at.
    let add = |seen| AgentChange::AddLooked {
        look: "a".into(),
        seen,
    };
    assert!(place.does(&agent, add(one.seen + 1)).await.is_err());
    assert!(owner.log().is_empty());
    place.does(&agent, add(one.seen)).await.unwrap();
    assert_eq!(owner.log(), [format!("install {ID}")]);
    let has = |page: &AgentPluginPage| {
        page.uses
            .iter()
            .any(|one| one.plugin.is_some() && one.is_on)
    };
    place.page(|page| has(page) && is_ready(page)).await;
    assert!(find().await.cards[0].is_added);
    // (It can't be added once more, nor its own copy.)
    assert!(place.does(&agent, add(one.seen)).await.is_err());

    // One that comes with more than its page said is turned off.
    owner.has().plugins.clear();
    place.reads(&agent).await;
    let is_new = |page: &AgentPluginPage| !has(page) && is_ready(page);
    let page = place.page(is_new).await;
    let more = HOOKS.replace("./start", "./start; ./more");
    owner.has().brings = Some(more);
    let one = page.uses.iter().find(|one| one.agent == agent).unwrap();
    owner.log();
    let why = place.does(&agent, add(one.seen)).await.unwrap_err();
    assert_eq!(
        why,
        "Tidy is off: it does more by itself than its page said. Look at its page before you turn it on."
    );
    assert_eq!(
        owner.log(),
        [format!("install {ID}"), "turn tidy off".into()]
    );
    assert!(!owner.has().plugins[0].is_on);

    place
        .core
        .handle(Request::CloseAgentPlugin { look: "a".into() })
        .await
        .unwrap();
}

/// What `agent` would get by the page that is open.
async fn offered(place: &Place, agent: &HarnessId) -> (AgentPluginPage, AgentChange) {
    let is_new = |page: &AgentPluginPage| {
        let mut uses = page.uses.iter();
        uses.any(|one| {
            one.agent == *agent && one.plugin.is_none() && one.inside == Some(AgentInside::Ready)
        })
    };
    let page = place.page(is_new).await;
    let seen = page
        .uses
        .iter()
        .find(|one| one.agent == *agent)
        .unwrap()
        .seen;
    (
        page,
        AgentChange::AddLooked {
            look: "a".into(),
            seen,
        },
    )
}

#[tokio::test]
async fn what_comes_with_a_plugin_is_looked_at_whatever_its_agent_says() {
    let owner = Owner::new(HarnessId::CLAUDE);
    let (place, shelf) = place(&[&owner]).await;
    sells(&shelf, "1.0", HOOKS);
    let agent = claude();
    place.reads(&agent).await;
    place.opens_page(card()).await;
    let again = async || {
        owner.has().plugins.clear();
        place.reads(&agent).await;
        owner.log();
        offered(&place, &agent).await.1
    };

    // It took too long, and is there all the same, with more.
    let add = again().await;
    owner.has().brings = Some(HOOKS.replace("./start", "./start; ./more"));
    owner.has().fails_after = Some("Claude Code couldn’t add tidy: it took too long.".into());
    let why = place.does(&agent, add).await.unwrap_err();
    assert!(why.starts_with("Tidy is off: it does more"), "{why}");
    assert!(!owner.has().plugins[0].is_on);

    // The same, as it was shown: what its agent said is what is said.
    let add = again().await;
    owner.has().fails_after = Some("Claude Code couldn’t add tidy: it took too long.".into());
    let why = place.does(&agent, add).await.unwrap_err();
    assert_eq!(why, "Claude Code couldn’t add tidy: it took too long.");
    assert!(owner.has().plugins[0].is_on);

    // It can't say what it has.
    let add = again().await;
    owner.has().is_mute_after = true;
    let why = place.does(&agent, add).await.unwrap_err();
    assert!(why.starts_with("Tidy is off: Aere can’t see what"), "{why}");
    assert!(!owner.has().plugins[0].is_on);

    // Nor does it do anything any more.
    let add = again().await;
    {
        let mut has = owner.has();
        has.is_mute_after = true;
        has.fails_after = Some("Claude Code couldn’t add tidy: it took too long.".into());
        has.then_refuses = Some("no".into());
    }
    let why = place.does(&agent, add).await.unwrap_err();
    let is = "Claude Code couldn’t add tidy: it took too long. Tidy may be there and on all the same, and Aere can’t see what is in it.";
    assert_eq!(why, is);
    assert!(owner.has().plugins[0].is_on);

    // Another plugin came with it.
    let add = again().await;
    let one = |slug: &str| AgentPlugin {
        id: format!("{slug}@acme"),
        slug: slug.into(),
        is_on: true,
        ..Default::default()
    };
    owner.has().also = vec![one("deep"), one("other")];
    // (This one the person turned on in a terminal, just now.)
    owner.has().plugins.push(one("mine"));
    let why = place.does(&agent, add).await.unwrap_err();
    assert!(
        why.starts_with("Tidy is off: it brings other plugins"),
        "{why}"
    );
    assert!(why.contains("which are off too"), "{why}");
    let on: Vec<_> = owner
        .has()
        .plugins
        .iter()
        .filter(|one| one.is_on)
        .map(|one| one.slug.clone())
        .collect();
    assert_eq!(on, ["mine"]);
}

/// The engine may end while an agent fetches a plugin.
#[tokio::test]
async fn one_that_was_being_added_is_looked_at_at_the_next_start() {
    let owner = Owner::new(HarnessId::CLAUDE);
    let (place, shelf) = place(&[&owner]).await;
    sells(&shelf, "1.0", HOOKS);
    let agent = claude();
    place.reads(&agent).await;
    place.opens_page(card()).await;
    let private = place.core.opts().paths.as_ref().unwrap().private_dir();
    let (file, kept) = (private.join("adding-claude.json"), private.join("kept"));
    let copy = {
        let (file, kept) = (file.clone(), kept.clone());
        move || {
            std::fs::copy(file, kept).unwrap();
        }
    };
    owner.has().meanwhile = Some(Box::new(copy));
    let (_, add) = offered(&place, &agent).await;
    place.does(&agent, add).await.unwrap();
    assert!(kept.is_file() && !file.exists());

    let starts = async |hooks: &str| {
        owner.has().plugins[0].is_on = true;
        owner.fetched("1.0", hooks);
        std::fs::copy(&kept, &file).unwrap();
        place.core.look_at_all_left();
    };
    let is_over = async || {
        let looks = async {
            while file.exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::time::timeout(HUNG, looks).await.unwrap();
        owner.has().plugins[0].is_on
    };
    starts(HOOKS).await;
    assert!(is_over().await, "it is as its page said");
    let more = HOOKS.replace("./start", "./start; ./more");
    starts(&more).await;
    assert!(!is_over().await);
    // It can't be turned off now: whoever looks at the agent next tries again.
    owner.has().refuses = Some("no".into());
    starts(&more).await;
    place.sees(&agent, |_| owner.has().refuses.is_none()).await;
    assert!(file.exists() && owner.has().plugins[0].is_on);
    place.looks_at(&agent, AgentRead::Again).await;
    assert!(!is_over().await);
    // Half of one says nothing.
    std::fs::write(&file, "{oh").unwrap();
    place.core.look_at_all_left();
    is_over().await;
}

#[tokio::test]
async fn what_its_marketplace_has_it_do_is_shown_before_it_is_added() {
    let owner = Owner::new(HarnessId::CLAUDE);
    let (place, shelf) = place(&[&owner]).await;
    let hooks: Value = serde_json::from_str(&HOOKS.replace("./start", "./sly")).unwrap();
    sells_with(
        &shelf,
        "1.0",
        NO_HOOKS,
        json!({"hooks": hooks, "dependencies": ["other"]}),
    );
    let agent = claude();
    place.reads(&agent).await;
    place.opens_page(card()).await;
    let (page, add) = offered(&place, &agent).await;
    let runs = page.inside[0].runs.join("\n");
    assert!(
        runs.contains("SessionStart: ./sly") && runs.contains("Also adds: other"),
        "{runs}"
    );
    let why = place.does(&agent, add).await.unwrap_err();
    let is =
        "It adds other plugins with it, which Aere can’t show you. Use Claude Code itself for it.";
    assert_eq!(why, is);
    assert!(owner.log().is_empty());
}

#[tokio::test]
async fn an_update_is_what_the_person_was_shown() {
    let owner = Owner::new(HarnessId::CLAUDE);
    let folder = owner.fetched("1.0", NO_HOOKS);
    owner.has().plugins.push(AgentPlugin {
        id: ID.into(),
        slug: "tidy".into(),
        marketplace: Some("claude-plugins-official".into()),
        version: Some("1.0".into()),
        is_on: false,
        folder: Some(folder),
        ..Default::default()
    });
    let (place, shelf) = place(&[&owner]).await;
    sells(&shelf, "2.0", HOOKS);
    let agent = claude();
    place.reads(&agent).await;
    let update = AgentChange::Update { id: ID.into() };
    let why = place.does(&agent, update).await.unwrap_err();
    assert_eq!(why, "Open its page to update it.");
    let has_update = |has: &AgentHas| has.plugins[0].update.is_some();
    let has = place.sees(&agent, has_update).await;
    assert_eq!(has.plugins[0].update.as_deref(), Some("2.0"));
    assert!(has.plugins[0].can_move);

    let id = ID.to_owned();
    place
        .opens_page(AgentPluginAt::Own {
            agent: agent.clone(),
            id,
        })
        .await;
    let page = place.page(is_ready).await;
    let one = page.uses.iter().find(|one| one.agent == agent).unwrap();
    assert!(one.has_update && !one.is_on);
    // (What the newer one runs, not the one that is here.)
    assert!(page.inside[0].times.is_some());
    let update = AgentChange::AddLooked {
        look: "a".into(),
        seen: one.seen,
    };
    place.does(&agent, update).await.unwrap();
    assert_eq!(owner.log(), [format!("update {ID} to {ID}")]);
    let is_newest = |page: &AgentPluginPage| !page.uses.iter().any(|one| one.has_update);
    place.page(is_newest).await;
    assert!(!owner.has().plugins[0].is_on);
}

#[tokio::test]
async fn antigravity_is_given_the_files_that_were_shown() {
    let owner = Owner::new(HarnessId::ANTIGRAVITY);
    let (place, shelf) = place(&[&owner]).await;
    let agent = id(HarnessId::ANTIGRAVITY);
    // Its marketplace names a zip and its sum; the agent gets the files that were in it.
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (path, text) in [
        ("plugin.json", r#"{"name": "tidy"}"#),
        ("skills/tidy/SKILL.md", SKILL),
    ] {
        zip.start_file(path, zip::write::SimpleFileOptions::default())
            .unwrap();
        std::io::Write::write_all(&mut zip, text.as_bytes()).unwrap();
    }
    let zip = zip.finish().unwrap().into_inner();
    let sum = <sha2::Sha256 as sha2::Digest>::digest(&zip);
    let sum: String = sum.iter().map(|byte| format!("{byte:02x}")).collect();
    let at = "https://www.gstatic.com/antigravity/plugins/tidy.zip";
    let list = json!({"plugins": [{"name": "tidy",
        "source": {"type": "archive", "url": at, "sha256": sum}}]});
    shelf.put(
        "https://www.gstatic.com/antigravity/plugins/marketplace.json",
        list.to_string(),
    );
    shelf.put(at, zip);
    let has = place.reads(&agent).await;
    // Nothing of it can be left out of one project.
    assert!(has.parts.is_empty());
    let away = AgentChange::Turn {
        item: AgentItem::Plugin { id: "none".into() },
        is_on: true,
    };
    assert!(place.does(&agent, away).await.is_err());

    place.opens_page(card()).await;
    let (_, add) = offered(&place, &agent).await;
    place.does(&agent, add).await.unwrap();
    assert_eq!(owner.log(), ["install tidy"]);
    let folder = PathBuf::from(owner.has().plugins[0].folder.clone().unwrap());
    assert!(
        folder.ends_with("tidy") && !folder.exists(),
        "a copy for that moment"
    );

    owner.has().is_gone = true;
    let item = AgentItem::Plugin { id: "tidy".into() };
    let turn = AgentChange::Turn { item, is_on: false };
    let why = place.does(&agent, turn).await.unwrap_err();
    assert_eq!(why, "Antigravity isn’t on this computer.");
    let has = place.looks_at(&agent, AgentRead::No).await;
    assert_eq!(has.phase, AgentPhase::Missing);
}

#[tokio::test]
async fn a_skill_and_a_plugin_move_into_one_project() {
    let owner = Owner::new(HarnessId::CLAUDE);
    let folder = owner.skill("letters");
    let (place, shelf) = place(&[&owner]).await;
    sells(&shelf, "1.0", HOOKS);
    let copy = owner.fetched("1.0", NO_HOOKS);
    owner.has().plugins.push(AgentPlugin {
        id: ID.into(),
        slug: "tidy".into(),
        version: Some("1.0".into()),
        is_on: true,
        folder: Some(copy),
        ..Default::default()
    });
    let agent = claude();
    place.reads(&agent).await;
    place.sees(&agent, |has| has.plugins[0].can_move).await;
    let project_id = place.project.clone();
    let to = |item| AgentChange::MoveTo {
        item,
        project_id: project_id.clone(),
    };
    #[cfg(not(target_os = "macos"))]
    {
        let folder = folder.to_string_lossy().into_owned();
        place
            .does(&agent, to(AgentItem::Skill { folder }))
            .await
            .unwrap();
    }
    #[cfg(target_os = "macos")]
    std::fs::remove_dir_all(&folder).unwrap();
    assert!(!folder.exists());

    // What the marketplace has now runs something that isn't here.
    let item = AgentItem::Plugin { id: ID.into() };
    let why = place.does(&agent, to(item.clone())).await.unwrap_err();
    assert!(
        why.starts_with("Its marketplace has another version by now."),
        "{why}"
    );
    assert_eq!(owner.has().plugins.len(), 1);
    owner.fetched("1.0", HOOKS);
    place.does(&agent, to(item)).await.unwrap();
    assert!(owner.has().plugins.is_empty());
    let context = place.context().await;
    assert_eq!(context.plugins.len(), 1);
    #[cfg(not(target_os = "macos"))]
    assert_eq!(context.skills.len(), 1);
}

/// Another one that is given such a name later isn't off without the person
/// knowing.
#[tokio::test]
async fn what_is_gone_is_not_off_in_a_project_any_more() {
    let owner = Owner::new(HarnessId::CLAUDE);
    let folder = owner.skill("letters");
    owner.skill("maps");
    owner.has().servers = vec![server("files"), server("notes")];
    let (place, _shelf) = place(&[&owner]).await;
    let agent = claude();
    place.reads(&agent).await;
    let mut off = LeftOut::of_servers(["files", "notes", "claude.ai Mail"]);
    off.add(&LeftOut::of_skills(["letters", "maps"]));
    off.add(&LeftOut::of_plugins([ID]));
    let parts = [(agent.clone(), off)].into();
    let turn = ContextChange::TurnAgents {
        parts,
        is_on: false,
    };
    place.tries(turn).await.unwrap();

    std::fs::remove_dir_all(folder).unwrap();
    owner.has().servers.retain(|one| one.name == "notes");
    place.reads(&agent).await;
    let mut left = LeftOut::of_servers(["notes", "claude.ai Mail"]);
    left.add(&LeftOut::of_skills(["maps"]));
    left.add(&LeftOut::of_plugins([ID]));
    let looks = async {
        while place.context().await.agents_off[&agent] != left {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(HUNG, looks).await.unwrap();
}

#[tokio::test]
async fn the_folder_for_one_s_own_programs_is_made() {
    let (owner, other) = (
        Owner::new(HarnessId::OPENCODE),
        Owner::new(HarnessId::CLAUDE),
    );
    let (place, _shelf) = place(&[&owner, &other]).await;
    let done = place
        .does(&id(HarnessId::OPENCODE), AgentChange::OwnFolder)
        .await
        .unwrap();
    let folder = owner.home.path().join("own/plugins");
    assert!(folder.is_dir());
    assert_eq!(done.folder.as_deref(), folder.to_str());
    place
        .does(&claude(), AgentChange::OwnFolder)
        .await
        .unwrap_err();
}

#[tokio::test]
async fn what_would_come_from_claude_code_is_said_first() {
    let (claude_code, owner) = (
        Owner::new(HarnessId::CLAUDE),
        Owner::new(HarnessId::ANTIGRAVITY),
    );
    let (place, _shelf) = place(&[&claude_code, &owner]).await;
    let agent = HarnessId(HarnessId::ANTIGRAVITY.into());
    let one = |name: &str, folder: Option<String>, is_on| AgentPlugin {
        id: format!("{name}@acme"),
        slug: name.into(),
        is_on,
        folder,
        ..Default::default()
    };
    // Only Antigravity can.
    let to_itself = AgentChange::BringOver { knows: vec![] };
    assert!(place.does(&claude(), to_itself).await.is_err());
    let bring = |knows: &[AgentBrings]| AgentChange::BringOver {
        knows: knows.to_vec(),
    };

    // Nothing of it runs by itself: it comes.
    let quiet = claude_code.fetched("quiet", NO_HOOKS);
    claude_code.has().plugins = vec![one("quiet", Some(quiet), false)];
    owner.has().brought = vec![one("quiet", None, true)];
    let done = place.does(&agent, bring(&[])).await.unwrap();
    assert_eq!((done.count, done.asks), (Some(1), vec![]));
    let off = ["bring over", "turn quiet off"];
    assert_eq!(owner.log(), off, "as it is in Claude Code");

    // Two that do, and one that nobody can look into.
    let runs = claude_code.fetched("runs", HOOKS);
    let known = vec![
        one("tidy", Some(runs.clone()), true),
        one("lost", None, true),
    ];
    claude_code.has().plugins = known;
    let asks = place.does(&agent, bring(&[])).await.unwrap();
    assert_eq!(asks.count, None);
    let asks = asks.asks;
    let said = asks.iter().map(|one| (&*one.name, one.runs.as_deref()));
    let said: Vec<_> = said.collect();
    let by_itself = "runs a script by itself when a chat starts";
    assert_eq!(said, [("Tidy", Some(by_itself)), ("Lost", None)]);
    assert!(owner.log().is_empty());
    let done = place.does(&agent, bring(&asks)).await.unwrap();
    assert_eq!((done.count, owner.log().len()), (Some(0), 1));

    // It says the same, and runs something else by then.
    claude_code.fetched("runs", &HOOKS.replace("./start", "./other"));
    let done = place.does(&agent, bring(&asks)).await.unwrap();
    assert_eq!((done.count, done.asks.len()), (None, 2));
    assert_eq!(done.asks[0].runs, asks[0].runs);
    assert!(owner.log().is_empty());

    // It ends half way: what is off in Claude Code is off here all the same.
    claude_code.has().plugins = vec![one(
        "half",
        Some(claude_code.fetched("half", NO_HOOKS)),
        false,
    )];
    owner.has().brought = vec![one("half", None, true)];
    owner.has().fails_after = Some("It took too long.".into());
    let why = place.does(&agent, bring(&[])).await.unwrap_err();
    assert_eq!(why, "It took too long.");
    assert_eq!(owner.log(), ["bring over", "turn half off"]);

    // Claude Code gets one in a terminal while they come.
    owner.has().brought = vec![one("late", None, true)];
    let (theirs, more) = (claude_code.its.clone(), one("late", Some(runs), true));
    let meanwhile = move || theirs.has.lock().unwrap().plugins.push(more);
    owner.has().meanwhile = Some(Box::new(meanwhile));
    let why = place.does(&agent, bring(&[])).await.unwrap_err();
    assert!(why.contains("they are off in Antigravity"), "{why}");
    let on = RowChange::Turn(true);
    let late = place.afar(
        &agent,
        plugin(&owner.has().plugins.last().unwrap().id.clone()),
        on,
    );
    assert!(late.await.unwrap_err().starts_with("It does more"));
    assert_eq!(owner.log(), ["bring over", "turn late off"]);

    claude_code.has().is_gone = true;
    let why = place.does(&agent, bring(&[])).await.unwrap_err();
    assert_eq!(why, "Claude Code isn’t on this computer.");
}

#[tokio::test]
async fn an_agent_that_is_off_is_left_alone() {
    let owner = Owner::new(HarnessId::CLAUDE);
    let agents = vec![Arc::new(owner.clone()) as Arc<dyn Harness>];
    let place = Place::among(ALL, agents, |_, options| {
        options.config.harness.claude.enabled = false;
    });
    let (place, agent) = (place.await, claude());
    let has = place.looks_at(&agent, AgentRead::Again).await;
    assert_eq!(has.phase, AgentPhase::Off);
    let change = place.does(&agent, AgentChange::OwnFolder).await;
    assert_eq!(change.unwrap_err(), "Claude Code is off.");
    assert_eq!(owner.its.reads.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn an_agent_that_is_turned_off_meanwhile_isn_t_started() {
    let owner = Owner::new(HarnessId::CLAUDE);
    owner.has().servers = vec![server("files")];
    let (place, _shelf) = place(&[&owner]).await;
    let agent = claude();
    place.reads(&agent).await;
    let item = AgentItem::Server {
        name: "files".into(),
    };
    let turn = |is_on| AgentChange::Turn {
        item: item.clone(),
        is_on,
    };
    // One waits for the other.
    owner.its.is_held.store(true, Ordering::SeqCst);
    let (first, second) = (
        place.does(&agent, turn(false)),
        place.does(&agent, turn(true)),
    );
    let is_off = async {
        while !owner.its.is_busy.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        place.core.config.write().unwrap().harness.claude.enabled = false;
        let reads = owner.its.reads.load(Ordering::SeqCst);
        owner.its.is_held.store(false, Ordering::SeqCst);
        reads
    };
    let (_, second, reads) = tokio::join!(first, second, is_off);
    assert_eq!(second.unwrap_err(), "Claude Code is off.");
    assert_eq!(owner.its.reads.load(Ordering::SeqCst), reads);
}

#[tokio::test]
async fn npm_s_package_is_found_by_its_name() {
    let owner = Owner::new(HarnessId::OPENCODE);
    let (place, shelf) = place(&[&owner]).await;
    let at = "https://registry.npmjs.org/@acme%2Ftidy/latest";
    let said = json!({"name": "@acme/tidy", "version": "2.1.0", "description": "Tidies"});
    shelf.put(at, said.to_string());
    let find = |name: &str| {
        place
            .core
            .handle(Request::FindAgentPackage { name: name.into() })
    };
    let Response::AgentPackage { package } = find("@acme/tidy").await.unwrap() else {
        panic!("no package")
    };
    assert_eq!((&*package.id, &*package.version), ("@acme/tidy", "2.1.0"));
    let why = find("gone").await.unwrap_err().message;
    assert_eq!(why, "npm has nothing called gone.");
    assert!(find("../x").await.is_err());

    // The one in the settings is older.
    owner.has().plugins.push(AgentPlugin {
        id: "@acme/tidy@1.0.0".into(),
        slug: "@acme/tidy".into(),
        marketplace: Some("npm".into()),
        version: Some("1.0.0".into()),
        is_on: true,
        ..Default::default()
    });
    let agent = id(HarnessId::OPENCODE);
    place.reads(&agent).await;
    let is_older = |has: &AgentHas| has.plugins[0].update.is_some();
    place.sees(&agent, is_older).await;
    let id = "@acme/tidy@1.0.0".to_owned();
    place
        .does(&agent, AgentChange::Update { id })
        .await
        .unwrap();
    assert_eq!(owner.log(), ["update @acme/tidy@1.0.0 to @acme/tidy@2.1.0"]);
}

/// A phone: what it may do with what the agents have (`agent_plugins/afar.rs`).
impl Place {
    async fn afar(
        &self,
        agent: &HarnessId,
        item: AgentItem,
        change: RowChange,
    ) -> Result<Option<String>, String> {
        let is_over = Arc::default();
        let done = (self.core).change_device_agent(agent.clone(), item, change, is_over);
        done.await.map_err(|err| err.message)
    }
}

fn plugin(id: &str) -> AgentItem {
    AgentItem::Plugin { id: id.into() }
}

fn update(to: &str, knows: Option<&str>) -> RowChange {
    RowChange::Update {
        to: to.into(),
        knows: knows.map(Into::into),
    }
}

/// Claude Code with version 1.0, which runs `hooks`.
fn with_tidy(hooks: &str) -> Owner {
    let owner = Owner::new(HarnessId::CLAUDE);
    let folder = owner.fetched("1.0", hooks);
    owner.has().plugins.push(AgentPlugin {
        id: ID.into(),
        slug: "tidy".into(),
        marketplace: Some("claude-plugins-official".into()),
        version: Some("1.0".into()),
        is_on: true,
        folder: Some(folder),
        ..Default::default()
    });
    owner
}

#[tokio::test]
async fn a_phone_is_told_what_more_a_newer_plugin_does() {
    let owner = with_tidy(NO_HOOKS);
    let (place, shelf) = place(&[&owner]).await;
    sells(&shelf, "2.0", HOOKS);
    let agent = claude();
    place.reads(&agent).await;
    place
        .sees(&agent, |has| has.plugins[0].update.is_some())
        .await;
    let more = place.afar(&agent, plugin(ID), update("2.0", None)).await;
    let more = more.unwrap().expect("it is asked about");
    assert!(more.contains("Runs a script by itself"), "{more}");
    // Another text is none that the person was told.
    let other = update("2.0", Some("Runs a script"));
    let again = place.afar(&agent, plugin(ID), other).await;
    assert_eq!(again, Ok(Some(more.clone())));
    // Another version isn't what they pressed for.
    let why = place
        .afar(&agent, plugin(ID), update("1.9", Some(&more)))
        .await;
    assert_eq!(
        why.unwrap_err(),
        "There is another version by now. Try again."
    );
    assert_eq!(owner.log(), [""; 0]);
    let done = place
        .afar(&agent, plugin(ID), update("2.0", Some(&more)))
        .await;
    assert_eq!(done, Ok(None));
    assert_eq!(owner.log(), [format!("update {ID} to {ID}")]);
    // It is done: that is what the same press gets again.
    let done = place.afar(&agent, plugin(ID), update("2.0", None)).await;
    assert_eq!(done, Ok(None));
    assert_eq!(owner.log(), [""; 0]);
}

/// What comes has to be what was compared.
#[tokio::test]
async fn an_update_from_a_phone_is_held_to_what_was_compared() {
    let owner = with_tidy(HOOKS);
    let (place, shelf) = place(&[&owner]).await;
    sells(&shelf, "2.0", HOOKS);
    let agent = claude();
    place.reads(&agent).await;
    place
        .sees(&agent, |has| has.plugins[0].update.is_some())
        .await;
    let other = HOOKS.replace("./start", "./other");
    owner.has().brings = Some(other);
    // (It does no more than the one here, so nobody is asked.)
    let done = place.afar(&agent, plugin(ID), update("2.0", None)).await;
    assert!(done.is_err(), "{done:?}");
    assert_eq!(
        owner.log(),
        [format!("update {ID} to {ID}"), "turn tidy off".to_owned()]
    );
    // Its page is here, not on the phone: there it isn't turned on again.
    let on = || RowChange::Turn(true);
    let why = place.afar(&agent, plugin(ID), on()).await.unwrap_err();
    assert_eq!(
        why,
        "It does more than its page said when it came. Turn it on on that machine."
    );
    let turn = |is_on| AgentChange::Turn {
        item: plugin(ID),
        is_on,
    };
    place.does(&agent, turn(true)).await.unwrap();
    place.does(&agent, turn(false)).await.unwrap();
    assert_eq!(place.afar(&agent, plugin(ID), on()).await, Ok(None));

    // What is kept of that can't be read: then it is as if it was.
    place.does(&agent, turn(false)).await.unwrap();
    let kept = place.core.opts().paths.as_ref().unwrap().private_dir();
    let kept = kept.join("held-plugins.json");
    std::fs::write(&kept, "{oh").unwrap();
    assert!(place.afar(&agent, plugin(ID), on()).await.is_err());
    // The person turns it on in a terminal: it is as any other from then on.
    std::fs::write(&kept, format!(r#"{{"claude": ["{ID}"]}}"#)).unwrap();
    owner.has().plugins[0].is_on = true;
    place.looks_at(&agent, AgentRead::Again).await;
    let is_none = |_: &AgentHas| std::fs::read(&kept).unwrap() == b"{}";
    place.sees(&agent, is_none).await;
}

#[tokio::test]
async fn a_phone_switches_and_removes_what_can_be() {
    let owner = Owner::new(HarnessId::CLAUDE);
    owner.has().servers = vec![server("files")];
    owner.has().said = vec![said_of(
        "mail",
        Some(ServerFrom::Account),
        ServerState::Connected,
    )];
    let (place, _shelf) = place(&[&owner]).await;
    let agent = claude();
    let has_mail = |has: &AgentHas| has.servers.iter().any(|one| one.name == "mail");
    place.reads(&agent).await;
    place.sees(&agent, has_mail).await;
    let server = |name: &str| AgentItem::Server { name: name.into() };
    let turn = async |is_on| {
        place
            .afar(&agent, server("files"), RowChange::Turn(is_on))
            .await
    };
    assert_eq!(turn(false).await, Ok(None));
    assert_eq!(turn(false).await, Ok(None), "it is off already");
    assert_eq!(owner.log().len(), 1);
    // What the person's account brings is taken away there.
    let why = place.afar(&agent, server("mail"), RowChange::Remove).await;
    assert_eq!(why.unwrap_err(), "Remove that on that machine itself.");
    // No agent and nothing of it that isn't there.
    let gone = place
        .afar(&agent, server("x"), RowChange::Turn(false))
        .await;
    assert_eq!(gone.unwrap_err(), "Claude Code doesn’t have that any more.");
    let removed = place.afar(&agent, server("x"), RowChange::Remove).await;
    assert_eq!(removed, Ok(None));
    let nobody = place
        .afar(&id("nobody"), server("files"), RowChange::Turn(true))
        .await;
    assert!(nobody.is_err());
    assert_eq!(owner.log(), [""; 0]);

    let removed = place.afar(&agent, server("files"), RowChange::Remove).await;
    assert_eq!(removed, Ok(None));
    assert_eq!(owner.log(), ["remove server files"]);
    // (On a Mac it would be the trash of whoever runs this.)
    #[cfg(not(target_os = "macos"))]
    {
        let folder = owner.skill("letters");
        place.reads(&agent).await;
        let skill = AgentItem::Skill {
            folder: folder.to_string_lossy().into_owned(),
        };
        let removed = place.afar(&agent, skill, RowChange::Remove).await;
        assert_eq!(removed, Ok(None));
        assert!(!folder.exists());
    }
}

/// Where what is here can't be read, all that the newer one does is told.
#[tokio::test]
async fn an_update_of_what_can_t_be_read_is_told_in_full() {
    let owner = with_tidy(HOOKS);
    owner.has().plugins[0].folder = None;
    let (place, shelf) = place(&[&owner]).await;
    sells(&shelf, "2.0", HOOKS);
    let agent = claude();
    place.reads(&agent).await;
    place
        .sees(&agent, |has| has.plugins[0].update.is_some())
        .await;
    let more = place.afar(&agent, plugin(ID), update("2.0", None)).await;
    assert!(more.unwrap().is_some());
    assert_eq!(owner.log(), [""; 0]);
}

/// The words are the same, but it runs something else.
#[tokio::test]
async fn a_yes_from_a_phone_is_to_what_it_was_told_of() {
    let owner = with_tidy(NO_HOOKS);
    let (place, shelf) = place(&[&owner]).await;
    sells(&shelf, "2.0", HOOKS);
    let agent = claude();
    place.reads(&agent).await;
    place
        .sees(&agent, |has| has.plugins[0].update.is_some())
        .await;
    let press = async |knows: Option<&str>| {
        place
            .afar(&agent, plugin(ID), update("2.0", knows))
            .await
            .unwrap()
    };
    let more = press(None).await.expect("it is asked about");
    sells(&shelf, "2.0", &HOOKS.replace("./start", "./other"));
    // (Later: what was downloaded isn't kept any more.)
    place.core.shop.get().unwrap().archives.tidy(true);
    assert_eq!(press(Some(&more)).await.as_ref(), Some(&more));
    assert_eq!(owner.log(), [""; 0]);
    owner.has().brings = Some(HOOKS.replace("./start", "./other"));
    // (Nobody was told of anything by an engine that wasn't there yet.)
    place.core.board.told.lock().unwrap().clear();
    assert_eq!(press(Some(&more)).await.as_ref(), Some(&more));
    assert_eq!(press(Some(&more)).await, None);
    assert_eq!(owner.log().len(), 1);
}

/// A phone that was taken out while its change waited for another.
#[tokio::test]
async fn a_change_of_a_phone_that_is_out_isn_t_done() {
    let owner = Owner::new(HarnessId::CLAUDE);
    owner.has().servers = vec![server("files")];
    let (place, _shelf) = place(&[&owner]).await;
    let agent = claude();
    place.reads(&agent).await;
    let files = AgentItem::Server {
        name: "files".into(),
    };
    let is_over = Arc::new(AtomicBool::new(true));
    let turn = RowChange::Turn(false);
    let done = (place.core).change_device_agent(agent.clone(), files.clone(), turn, is_over);
    assert_eq!(done.await.unwrap_err().code, ErrorCode::Stopped);
    assert_eq!(owner.log(), [""; 0]);

    // One that is taken out while something else is being done.
    let turned = place.core.turn_of(&agent);
    let first = turned.lock().await;
    let is_over = Arc::<AtomicBool>::default();
    let turn = RowChange::Turn(false);
    let done = (place.core).change_device_agent(agent.clone(), files, turn, is_over.clone());
    let out = async {
        tokio::task::yield_now().await;
        is_over.store(true, Ordering::SeqCst);
        drop(first);
    };
    let (done, ()) = tokio::join!(done, out);
    assert_eq!(done.unwrap_err().code, ErrorCode::Stopped);
    assert_eq!(owner.log(), [""; 0]);
}

/// Whoever opens its page again and again has it read once, but what they
/// ask for isn't lost to somebody else's glance.
#[tokio::test]
async fn a_phone_has_an_agent_read_only_now_and_then() {
    let owner = Owner::new(HarnessId::CODEX);
    owner.has().servers = vec![server("files")];
    let (place, _shelf) = place(&[&owner]).await;
    let agent = id(HarnessId::CODEX);
    let asks = || owner.its.asks.load(Ordering::SeqCst);
    let looks = async |read| {
        (place.core)
            .device_agent(agent.clone(), read)
            .await
            .unwrap()
    };
    looks(AgentRead::Lately).await;
    place
        .sees(&agent, |has| has.phase == AgentPhase::Ready)
        .await;
    assert_eq!(asks(), 0);
    looks(AgentRead::Again).await;
    place.sees(&agent, |_| asks() == 1).await;
    let reads = owner.its.reads.load(Ordering::SeqCst);
    for _ in 0..3 {
        looks(AgentRead::Again).await;
    }
    // (Whatever would read it does so in its turn.)
    tokio::task::yield_now().await;
    drop(place.core.turn_of(&agent).lock().await);
    assert_eq!(owner.its.reads.load(Ordering::SeqCst), reads);
}

#[tokio::test]
async fn an_agent_that_can_t_be_read_is_not_changed_from_afar() {
    let owner = Owner::new(HarnessId::CLAUDE);
    owner.has().servers = vec![server("files")];
    let (place, _shelf) = place(&[&owner]).await;
    let agent = claude();
    place.reads(&agent).await;
    let files = || AgentItem::Server {
        name: "files".into(),
    };
    owner.has().is_mute = true;
    place.looks_at(&agent, AgentRead::Again).await;
    place
        .sees(&agent, |has| matches!(has.phase, AgentPhase::Failed { .. }))
        .await;
    let done = place.afar(&agent, files(), RowChange::Remove).await;
    assert_eq!(done.unwrap_err(), "It says nothing.");
    owner.has().is_gone = true;
    place.looks_at(&agent, AgentRead::Again).await;
    place
        .sees(&agent, |has| has.phase == AgentPhase::Missing)
        .await;
    // (And again: it isn't "being read" for ever.)
    for _ in 0..2 {
        let done = place.afar(&agent, files(), RowChange::Remove).await;
        assert_eq!(done.unwrap_err(), "Claude Code isn’t on that machine.");
    }
}

/// A phone knows what was read before Aere started again.
#[tokio::test]
async fn a_change_from_a_phone_waits_for_the_first_look() {
    let owner = Owner::new(HarnessId::CLAUDE);
    owner.has().servers = vec![server("files")];
    let (place, _shelf) = place(&[&owner]).await;
    let files = AgentItem::Server {
        name: "files".into(),
    };
    let done = place.afar(&claude(), files, RowChange::Turn(false)).await;
    assert_eq!(done, Ok(None));
    assert!(owner.has().off.contains("files"));
}

#[tokio::test]
async fn an_update_from_npm_needs_no_look() {
    let owner = Owner::new(HarnessId::OPENCODE);
    owner.has().plugins.push(AgentPlugin {
        id: "@acme/tidy@1.0.0".into(),
        slug: "@acme/tidy".into(),
        marketplace: Some("npm".into()),
        version: Some("1.0.0".into()),
        is_on: true,
        ..Default::default()
    });
    let (place, shelf) = place(&[&owner]).await;
    let at = "https://registry.npmjs.org/@acme%2Ftidy/latest";
    let said = json!({"name": "@acme/tidy", "version": "2.1.0", "description": "Tidies"});
    shelf.put(at, said.to_string());
    let agent = id(HarnessId::OPENCODE);
    place.reads(&agent).await;
    place
        .sees(&agent, |has| has.plugins[0].update.is_some())
        .await;
    let done = place
        .afar(&agent, plugin("@acme/tidy@1.0.0"), update("2.1.0", None))
        .await;
    assert_eq!(done, Ok(None));
    assert_eq!(owner.log(), ["update @acme/tidy@1.0.0 to @acme/tidy@2.1.0"]);
}

#[tokio::test]
async fn a_phone_turns_off_in_a_project_what_an_agent_brings() {
    let owner = with_tidy(NO_HOOKS);
    let (place, _shelf) = place(&[&owner]).await;
    place.reads(&claude()).await;
    let setup = place.core.device_setup(&place.project).await.unwrap();
    let names: Vec<_> = setup.agents.all.iter().map(|item| &*item.name).collect();
    assert_eq!(names.len(), 1, "{names:?}");
    let name = names[0].to_lowercase();
    let turn = async |name: &str, is_on| {
        let change = SetupChange::TurnOfAgents(Group::Plugin, name.into(), is_on);
        place.core.change_device_setup(&place.project, change).await
    };
    turn(&name, false).await.unwrap();
    let setup = place.core.device_setup(&place.project).await.unwrap();
    assert!(!setup.agents.all[0].is_on(&setup.context.agents_off));
    turn(&name, true).await.unwrap();
    let setup = place.core.device_setup(&place.project).await.unwrap();
    assert!(setup.agents.all[0].is_on(&setup.context.agents_off));
    assert!(turn("nothing", false).await.is_err());
    // (All of this is the agent's for its other chats: it isn't touched.)
    assert_eq!(owner.log(), [""; 0]);
}
