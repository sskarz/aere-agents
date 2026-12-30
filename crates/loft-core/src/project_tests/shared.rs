// Changed for Aere Agents: new here.
//! The servers that agents have in the person's own settings: off in a
//! project, moved into it and back. The agents and their settings are
//! stand-ins, the server is a program on this computer.

use super::given::Place;
use super::tools::{place_among, tool_in};
use super::*;
use loft_harness::own::{OwnServer, Runs};
use loft_harness::{SessionCommand, SessionConfig, SessionHandle, Takes};
use loft_protocol::project_kit::{Part, SetupChange};
use loft_protocol::{AgentsTools, ContextChange, ErrorBody, ProjectContext};
use std::path::PathBuf;

const KEY: &str = "a-very-secret-key";

type Does = Box<dyn FnOnce(&mut Vec<OwnServer>, &str) -> anyhow::Result<()> + Send>;

#[derive(Default)]
struct Settings {
    servers: Vec<OwnServer>,
    is_unreadable: bool,
    /// What they are after the next look.
    then: Option<Vec<OwnServer>>,
    /// What happens to the next change instead of it.
    does: Vec<Does>,
    asked: usize,
    /// How its chats were started, and their other ends.
    chats: Vec<(SessionConfig, SessionEnds)>,
}

/// An agent with settings of its own.
#[derive(Clone)]
struct Owner(&'static str, Arc<Mutex<Settings>>);

impl Owner {
    fn new(id: &'static str) -> Self {
        Self(id, Arc::default())
    }

    fn has(&self, server: OwnServer) {
        self.1.lock().unwrap().servers.push(server);
    }

    fn servers(&self) -> Vec<OwnServer> {
        self.1.lock().unwrap().servers.clone()
    }

    fn names(&self) -> Vec<String> {
        self.servers().into_iter().map(|one| one.name).collect()
    }

    fn does(
        &self,
        does: impl FnOnce(&mut Vec<OwnServer>, &str) -> anyhow::Result<()> + Send + 'static,
    ) {
        self.1.lock().unwrap().does.push(Box::new(does));
    }

    fn change(
        &self,
        name: &str,
        change: impl FnOnce(&mut Vec<OwnServer>) -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        // (Without the lock: another one may look meanwhile.)
        let does = {
            let mut settings = self.1.lock().unwrap();
            (!settings.does.is_empty()).then(|| settings.does.remove(0))
        };
        let mut servers = self.servers();
        let done = match does {
            Some(does) => does(&mut servers, name),
            None => change(&mut servers),
        };
        self.1.lock().unwrap().servers = servers;
        done
    }
}

impl Harness for Owner {
    fn id(&self) -> HarnessId {
        HarnessId(self.0.into())
    }

    fn capabilities(&self) -> loft_harness::Capabilities {
        Default::default()
    }

    fn takes(&self) -> Takes {
        Takes {
            without: self.0 != HarnessId::ANTIGRAVITY,
            ..Default::default()
        }
    }

    fn open_session(&self, cfg: SessionConfig) -> anyhow::Result<SessionHandle> {
        let (handle, ends) = SessionHandle::pair();
        self.1.lock().unwrap().chats.push((cfg, ends));
        Ok(handle)
    }

    fn own_servers(
        &self,
        _: &HashMap<String, String>,
        _: Option<PathBuf>,
    ) -> anyhow::Result<Option<Vec<OwnServer>>> {
        let mut settings = self.1.lock().unwrap();
        settings.asked += 1;
        anyhow::ensure!(!settings.is_unreadable, "damaged near {KEY}");
        let now = settings.servers.clone();
        if let Some(then) = settings.then.take() {
            settings.servers = then;
        }
        Ok(Some(now))
    }

    fn add_own_server(
        &self,
        _: &HashMap<String, String>,
        _: Option<PathBuf>,
        server: &OwnServer,
    ) -> anyhow::Result<()> {
        self.change(&server.name, |servers| {
            servers.push(server.clone());
            Ok(())
        })
    }

    fn remove_own_server(
        &self,
        _: &HashMap<String, String>,
        _: Option<PathBuf>,
        server: &OwnServer,
    ) -> anyhow::Result<()> {
        self.change(&server.name, |servers| {
            servers.retain(|one| one.name != server.name);
            Ok(())
        })
    }
}

fn agents<const N: usize>(ids: [&'static str; N]) -> [Owner; N] {
    ids.map(Owner::new)
}

async fn place(owners: &[Owner]) -> Place {
    let all = owners
        .iter()
        .map(|one| Arc::new(one.clone()) as Arc<dyn Harness>);
    place_among(all.collect()).await
}

fn ids<const N: usize>(ids: [&str; N]) -> Vec<HarnessId> {
    ids.map(|id| HarnessId(id.into())).into()
}

impl Place {
    /// A server that starts.
    fn works(&self, name: &str) -> OwnServer {
        OwnServer {
            name: name.into(),
            is_on: true,
            runs: Runs::Program(vec![self.server(), "it’s one arg".into()]),
            keys: [("DISCORD_TOKEN".to_owned(), KEY.to_owned())].into(),
            obstacle: None,
        }
    }

    async fn agents_have(&self) -> AgentsTools {
        let project_id = self.project.clone();
        match self.core.handle(Request::AgentsTools { project_id }).await {
            Ok(Response::AgentsTools { found }) => found,
            other => panic!("{other:?}"),
        }
    }

    async fn moves(
        &self,
        name: &str,
        agents: Vec<HarnessId>,
    ) -> Result<(String, Vec<String>), ErrorBody> {
        let request = self.move_here(name, agents).await;
        moved(self.core.handle(request).await)
    }

    /// As the person asks for it, who sees what is there now.
    async fn move_here(&self, name: &str, agents: Vec<HarnessId>) -> Request {
        let found = self.agents_have().await.tools.into_iter();
        let it = found
            .filter(|tool| tool.name == name)
            .find(|tool| tool.agents == agents);
        Request::MoveToolHere {
            project_id: self.project.clone(),
            name: name.to_owned(),
            agents,
            seen: it.map(|tool| tool.seen).unwrap_or_default(),
        }
    }

    async fn moves_back(&self, tool: &str) -> Result<(String, Vec<String>), ErrorBody> {
        let (project_id, tool_id) = (self.project.clone(), tool.to_owned());
        moved(
            self.core
                .handle(Request::MoveToolBack {
                    project_id,
                    tool_id,
                })
                .await,
        )
    }

    async fn turns(&self, name: &str, agents: Vec<HarnessId>, is_on: bool) -> ProjectContext {
        let name = name.to_owned();
        self.gives(ContextChange::TurnAgentsTool {
            name,
            agents,
            is_on,
        })
        .await
    }

    /// The project's tools and those of `owner`, by name: a tool is in one of
    /// the two, whatever happened.
    async fn has(&self, owner: &Owner) -> (usize, usize) {
        (self.context().await.tools.len(), owner.names().len())
    }
}

fn moved(answer: crate::CoreResult<Response>) -> Result<(String, Vec<String>), ErrorBody> {
    match answer? {
        Response::ToolMoved { tool_id, left } => Ok((tool_id, left)),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn what_agents_have_is_named_once_and_nothing_more_is_said() {
    let [claude, codex, opencode, antigravity] = agents([
        HarnessId::CLAUDE,
        HarnessId::CODEX,
        HarnessId::OPENCODE,
        HarnessId::ANTIGRAVITY,
    ]);
    let all = [claude, codex, opencode, antigravity];
    let place = place(&all).await;
    let [claude, codex, opencode, antigravity] = all;
    claude.has(place.works("GitHub"));
    antigravity.has(place.works("GitHub"));
    let obstacle = Some("It only works there.".to_owned());
    codex.has(OwnServer {
        runs: Runs::Web("https://a.example".into()),
        obstacle: obstacle.clone(),
        ..place.works("GitHub")
    });
    // Ours, and one that is off there. (Another one may be called as we are.)
    claude.has(place.works(crate::OUR_SERVER));
    claude.has(OwnServer {
        is_on: false,
        ..place.works("Off")
    });
    opencode.1.lock().unwrap().is_unreadable = true;
    let found = place.agents_have().await;
    let said: Vec<_> = (found.tools.iter())
        .map(|tool| (&*tool.name, tool.agents.clone(), tool.obstacle.clone()))
        .collect();
    assert_eq!(
        said,
        [
            ("GitHub", ids(["claude", "antigravity"]), None),
            ("GitHub", ids(["codex"]), obstacle),
        ]
    );
    assert_eq!(
        (found.tools[0].always.clone(), found.unread.clone()),
        (ids(["antigravity"]), ids(["opencode"]))
    );
    let whole = serde_json::to_string(&found).unwrap();
    assert!(!whole.contains(KEY) && !whole.contains("server"), "{whole}");
}

#[tokio::test]
async fn one_that_is_off_is_off_in_this_project_until_it_is_gone() {
    let owners = agents([HarnessId::CLAUDE, HarnessId::ANTIGRAVITY]);
    let mut place = place(&owners).await;
    let [claude, antigravity] = owners;
    claude.has(place.works("GitHub"));
    antigravity.has(place.works("GitHub"));
    let both = ids(["claude", "antigravity"]);
    let there = place.turns("GitHub", both.clone(), false).await;
    let claude_only: std::collections::BTreeMap<_, _> =
        [("claude".to_owned(), ["GitHub".to_owned()].into())].into();
    assert_eq!(there.agents_tools_off, claude_only);
    assert_eq!(claude.names(), ["GitHub"], "its settings stay as they are");
    assert!(
        place
            .tries(ContextChange::TurnAgentsTool {
                name: "GitHub".into(),
                agents: ids(["antigravity"]),
                is_on: false
            })
            .await
            .is_err()
    );

    // The stand-in that starts here is told of its own.
    let fake = ids([HarnessId::FAKE]);
    place.turns("Notes", fake.clone(), false).await;
    let thread = place.thread().await;
    let (session, _ends) = place.starts(&thread).await;
    assert_eq!(session.given.without, ["Notes"]);

    // One whose settings can't be read keeps its names; another forgets them.
    claude.1.lock().unwrap().is_unreadable = true;
    place.agents_have().await;
    assert!(
        place
            .context()
            .await
            .agents_tools_off
            .contains_key("claude")
    );
    claude.1.lock().unwrap().is_unreadable = false;
    // Nor does one that has none at all now: its file may be on its way.
    claude.1.lock().unwrap().servers.clear();
    place.agents_have().await;
    assert!(
        place
            .context()
            .await
            .agents_tools_off
            .contains_key("claude")
    );
    claude.has(place.works("Other"));
    place.agents_have().await;
    let left: Vec<_> = place.context().await.agents_tools_off.into_keys().collect();
    assert_eq!(left, [HarnessId::FAKE]);
    assert!(
        place
            .turns("Notes", fake, true)
            .await
            .agents_tools_off
            .is_empty()
    );
}

#[tokio::test]
async fn one_moves_here_and_back_and_is_the_same() {
    let owners = agents([HarnessId::CLAUDE, HarnessId::CODEX]);
    let place = place(&owners).await;
    let [claude, codex] = owners;
    let was = place.works("Discord");
    claude.has(place.works("Other"));
    claude.has(was.clone());
    codex.has(was.clone());
    place
        .turns("Discord", ids(["claude", "codex"]), false)
        .await;
    let (id, left) = place
        .moves("Discord", ids(["claude", "codex"]))
        .await
        .unwrap();
    assert!(left.is_empty(), "{left:?}");
    assert_eq!(
        (claude.names(), codex.names()),
        (vec!["Other".to_owned()], vec![])
    );
    let there = place.context().await;
    assert!(there.agents_tools_off.is_empty(), "that meant this one");
    let tool = tool_in(&there, &id);
    assert_eq!(
        (&*tool.name, tool.tool_count, tool.is_on),
        ("Discord", Some(2), true)
    );
    assert_eq!(tool.moved_from, ids(["claude", "codex"]));
    assert!(!format!("{there:?}").contains(KEY));

    // It works here, with its key.
    let chat = place.thread().await;
    let open = place.opens(&chat, &id).await;
    open.asks("initialize", 1);
    assert_eq!(open.asks("seen", 3)["result"]["key"], KEY);

    place.moves_back(&id).await.unwrap();
    open.ends();
    assert!(place.context().await.tools.is_empty());
    assert_eq!(claude.servers().last(), Some(&was));
    assert_eq!(codex.servers(), [was]);
    // Not even its key stays.
    let kits = std::fs::read_dir(place.dir.path().join("aere/private/kits")).unwrap();
    for kit in kits.flatten() {
        assert!(!kit.path().join("keys.json").exists());
    }
    let gone = place.moves_back(&id).await.unwrap_err();
    assert_eq!(gone.code, loft_protocol::ErrorCode::NotFound);
}

/// What the person saw is what moves, not another one that has its name since.
#[tokio::test]
async fn another_one_of_its_name_doesnt_move() {
    let owners = agents([HarnessId::CLAUDE]);
    let place = place(&owners).await;
    let [claude] = owners;
    let was = place.works("One");
    claude.has(was.clone());
    let request = place.move_here("One", ids(["claude"])).await;
    let other = OwnServer {
        keys: Default::default(),
        ..was.clone()
    };
    claude.1.lock().unwrap().servers = vec![other.clone()];
    let said = moved(place.core.handle(request.clone()).await).unwrap_err();
    assert!(said.message.contains("changed just now"));
    assert_eq!(claude.servers(), std::slice::from_ref(&other));
    // It changes while it is tried: the first look is ours, the second isn't.
    claude.1.lock().unwrap().servers = vec![was];
    claude.1.lock().unwrap().then = Some(vec![other.clone()]);
    let said = moved(place.core.handle(request).await).unwrap_err();
    assert!(said.message.contains("changed just now"));
    assert_eq!(claude.servers(), [other]);
    assert!(place.context().await.tools.is_empty());
}

/// It is off in another project: moved here and back it is still off there.
#[tokio::test]
async fn one_that_moved_elsewhere_stays_off() {
    let owners = agents([HarnessId::CLAUDE]);
    let mut place = place(&owners).await;
    let [claude] = owners;
    claude.has(place.works("One"));
    claude.has(place.works("Other"));
    let only = ids(["claude"]);
    let here = place.project.clone();
    let folder = place.dir.path().join("elsewhere");
    std::fs::create_dir(&folder).unwrap();
    let add = Request::AddProject {
        path: folder.to_string_lossy().into_owned(),
        name: None,
    };
    let other = match place.core.handle(add).await.unwrap() {
        Response::Project { project } => project.id,
        other => panic!("{other:?}"),
    };
    place.project = other.clone();
    place.turns("One", only.clone(), false).await;
    place.project = here.clone();
    let (id, _) = place.moves("One", only).await.unwrap();
    place.project = other.clone();
    place.agents_have().await;
    assert!(!place.context().await.agents_tools_off.is_empty());
    // Taken out there, it can still be put back.
    place.project = here.clone();
    place
        .gives(ContextChange::RemoveTool { id: id.clone() })
        .await;
    place.project = other.clone();
    place.agents_have().await;
    assert!(!place.context().await.agents_tools_off.is_empty());
    place.project = here;
    place
        .gives(ContextChange::RestoreTool { id: id.clone() })
        .await;
    place.moves_back(&id).await.unwrap();
    place.project = other;
    place.agents_have().await;
    assert!(!place.context().await.agents_tools_off.is_empty());
}

/// Whatever happens on the way, it is somewhere.
#[tokio::test]
async fn one_that_cant_move_stays_where_it_is() {
    let owners = agents([HarnessId::CLAUDE]);
    let place = place(&owners).await;
    let [claude] = owners;
    let only = ids(["claude"]);
    let broken = |runs: Runs| OwnServer {
        runs,
        ..place.works("One")
    };
    let missing = Runs::Program(vec!["/nowhere/at-all".into()]);
    let obstacle = Some("It only works there.".to_owned());
    let empty = [("TOKEN".to_owned(), String::new())].into();
    for (server, why) in [
        (
            OwnServer {
                obstacle,
                ..place.works("One")
            },
            "It only works there.",
        ),
        (
            OwnServer {
                keys: empty,
                ..place.works("One")
            },
            "TOKEN is empty",
        ),
        (broken(missing), "stays where it is"),
        (broken(Runs::Program(vec!["bin/x".into()])), "whole path"),
        // Not as it is read back.
        (
            OwnServer {
                keys: [("TOKEN".to_owned(), " a ".to_owned())].into(),
                ..place.works("One")
            },
            "can’t read",
        ),
        (
            broken(Runs::Program(vec![place.server(), "a\nb".into()])),
            "one line",
        ),
    ] {
        claude.1.lock().unwrap().servers = vec![server.clone()];
        let said = place.moves("One", only.clone()).await.unwrap_err();
        assert_eq!(said.code, loft_protocol::ErrorCode::Conflict);
        assert!(said.message.contains(why), "{why}: {}", said.message);
        assert_eq!(claude.servers(), [server]);
        assert!(place.context().await.tools.is_empty(), "{why}");
    }
    // The agents aren't the ones the person saw.
    claude.1.lock().unwrap().servers = vec![place.works("One")];
    assert!(place.moves("One", ids(["claude", "codex"])).await.is_err());
    assert!(place.moves("Two", only.clone()).await.is_err());
    assert_eq!(place.has(&claude).await, (0, 1));

    // It couldn't be taken out: it isn't here either, and no key is said.
    claude.does(|_, _| anyhow::bail!("no way with {KEY}"));
    let said = place.moves("One", only.clone()).await.unwrap_err().message;
    assert!(said.contains("no way") && !said.contains(KEY), "{said}");
    assert_eq!(place.has(&claude).await, (0, 1));
    // It said it did, and didn't.
    claude.does(|_, _| Ok(()));
    let said = place.moves("One", only.clone()).await.unwrap_err().message;
    assert_eq!(said, "Claude Code still has it.");
    assert_eq!(place.has(&claude).await, (0, 1));
    // It ran out of time, and did it.
    claude.does(|servers, _| {
        servers.clear();
        anyhow::bail!("it took too long")
    });
    let (id, left) = place.moves("One", only).await.unwrap();
    assert!(left.is_empty());
    assert_eq!(place.has(&claude).await, (1, 0));

    // Back: it fails, half of it was written, and it stays here alone.
    claude.does(|_, _| anyhow::bail!("full of {KEY}"));
    let said = place.moves_back(&id).await.unwrap_err().message;
    assert!(said.contains("full of") && !said.contains(KEY), "{said}");
    assert_eq!(place.has(&claude).await, (1, 0));
    // Another one took its name.
    claude.has(broken(Runs::Web("https://a.example".into())));
    let said = place.moves_back(&id).await.unwrap_err().message;
    assert_eq!(said, "Claude Code already has another One.");
    assert_eq!(place.has(&claude).await, (1, 1));
    // The very same: it only leaves the project.
    claude.1.lock().unwrap().servers = vec![place.works("One")];
    place.moves_back(&id).await.unwrap();
    assert_eq!(place.has(&claude).await, (0, 1));
}

#[tokio::test]
async fn an_agent_that_keeps_it_is_named_and_not_asked_to_take_it_back() {
    let owners = agents([HarnessId::CLAUDE, HarnessId::CODEX, HarnessId::OPENCODE]);
    let place = place(&owners).await;
    let [claude, codex, opencode] = owners;
    let was = place.works("One");
    for one in [&claude, &codex, &opencode] {
        one.has(was.clone());
    }
    // While the first is changed, another one takes the name in the second.
    let (second, other) = (
        codex.clone(),
        OwnServer {
            keys: Default::default(),
            ..was.clone()
        },
    );
    let new = other.clone();
    claude.does(move |servers, _| {
        servers.clear();
        second.1.lock().unwrap().servers = vec![new];
        Ok(())
    });
    opencode.does(|_, _| anyhow::bail!("it is read only"));
    let all = ids(["claude", "codex", "opencode"]);
    let (id, left) = place.moves("One", all).await.unwrap();
    assert_eq!(left, ["Codex has another One by now.", "it is read only"]);
    assert_eq!(codex.servers(), std::slice::from_ref(&other));
    let tool = tool_in(&place.context().await, &id);
    assert_eq!(tool.moved_from, ids(["claude"]));
    place.moves_back(&id).await.unwrap();
    assert_eq!(
        (claude.servers(), codex.servers()),
        (vec![was], vec![other])
    );
}

/// All of the agents have it again, or none.
#[tokio::test]
async fn half_a_way_back_is_undone() {
    let owners = agents([HarnessId::CLAUDE, HarnessId::CODEX]);
    let place = place(&owners).await;
    let [claude, codex] = owners;
    let was = place.works("One");
    for one in [&claude, &codex] {
        one.has(was.clone());
    }
    let (id, _) = place.moves("One", ids(["claude", "codex"])).await.unwrap();
    codex.does(|_, _| anyhow::bail!("it is read only"));
    let said = place.moves_back(&id).await.unwrap_err().message;
    assert_eq!(said, "it is read only");
    assert_eq!((claude.names().len(), codex.names().len()), (0, 0));
    // The first can't be cleaned up: that is said.
    claude.does(|servers, _| {
        servers.push(OwnServer {
            name: "One".into(),
            is_on: true,
            runs: Runs::Program(vec!["x".into()]),
            keys: Default::default(),
            obstacle: None,
        });
        anyhow::bail!("it broke")
    });
    assert_eq!(
        place.moves_back(&id).await.unwrap_err().message,
        "it broke Look for One in the settings of Claude Code."
    );
    claude.1.lock().unwrap().servers.clear();
    codex.1.lock().unwrap().is_unreadable = true;
    let said = place.moves_back(&id).await.unwrap_err().message;
    assert_eq!(said, "Aere couldn’t read Codex’s settings.");
    assert_eq!(place.has(&claude).await, (1, 0));
}

/// The tool, or the whole project, is deleted while the agents are asked.
#[tokio::test]
async fn one_that_is_deleted_meanwhile_goes_back() {
    let owners = agents([HarnessId::CLAUDE]);
    let place = place(&owners).await;
    let [claude] = owners;
    let was = place.works("One");
    claude.has(was.clone());
    let kits = place.dir.path().join("aere/private/kits");
    let lists = kits.join(place.project.as_str()).join("tools.json");
    claude.does(move |servers, _| {
        servers.clear();
        std::fs::remove_file(lists)?;
        Ok(())
    });
    let said = place
        .moves("One", ids(["claude"]))
        .await
        .unwrap_err()
        .message;
    assert_eq!(
        said,
        "It was removed from the project meanwhile, so it is back with Claude Code."
    );
    assert_eq!(claude.servers(), [was]);
}

/// Nobody can tell whether an agent still has it: it goes back there too.
#[tokio::test]
async fn one_that_may_be_gone_is_put_back() {
    let owners = agents([HarnessId::CLAUDE, HarnessId::CODEX]);
    let place = place(&owners).await;
    let [claude, codex] = owners;
    let was = place.works("One");
    for one in [&claude, &codex] {
        one.has(was.clone());
    }
    let settings = codex.1.clone();
    codex.does(move |servers, _| {
        servers.clear();
        settings.lock().unwrap().is_unreadable = true;
        Ok(())
    });
    let (id, left) = (place.moves("One", ids(["claude", "codex"])).await).unwrap();
    assert_eq!(left, ["Aere can’t tell whether Codex still has it."]);
    codex.1.lock().unwrap().is_unreadable = false;
    place.moves_back(&id).await.unwrap();
    assert_eq!(
        (claude.servers(), codex.servers()),
        (vec![was.clone()], vec![was])
    );
}

/// Two agents had it: both get it back, also when one can't at first.
#[tokio::test]
async fn it_goes_back_to_all_of_them() {
    let owners = agents([HarnessId::CLAUDE, HarnessId::CODEX, HarnessId::OPENCODE]);
    let place = place(&owners).await;
    let [claude, codex, opencode] = owners;
    let was = place.works("One");
    for one in [&claude, &codex, &opencode] {
        one.has(was.clone());
    }
    // The whole project goes while the last is asked.
    let (core, project_id) = (place.core.clone(), place.project.clone());
    opencode.does(move |servers, _| {
        servers.clear();
        let aside = loft_protocol::Event::ProjectAside { project_id };
        core.commit(vec![aside]).unwrap();
        Ok(())
    });
    claude.does(|servers, _| {
        servers.clear();
        Ok(())
    });
    claude.does(|_, _| anyhow::bail!("it is full"));
    let all = ids(["claude", "codex", "opencode"]);
    let said = place.moves("One", all).await.unwrap_err().message;
    assert_eq!(
        said,
        "It was removed from the project meanwhile, and it couldn’t go back: it is full"
    );
    assert_eq!(
        (codex.servers(), opencode.servers()),
        (vec![was.clone()], vec![was])
    );
    // It is nowhere else than in the project, which may come back.
    let kits = place.dir.path().join("aere/private/kits");
    let list = std::fs::read_to_string(kits.join(place.project.as_str()).join("tools.json"));
    assert!(list.unwrap().contains("One"));
}

/// It is changed here while it goes back: that isn't lost.
#[tokio::test]
async fn one_that_changes_on_its_way_back_stays() {
    let owners = agents([HarnessId::CLAUDE]);
    let place = place(&owners).await;
    let [claude] = owners;
    let was = place.works("One");
    claude.has(was.clone());
    let (id, _) = place.moves("One", ids(["claude"])).await.unwrap();
    let kits = place.dir.path().join("aere/private/kits");
    let list = kits.join(place.project.as_str()).join("tools.json");
    claude.does(move |servers, _| {
        servers.push(was);
        let text = std::fs::read_to_string(&list)?;
        std::fs::write(&list, text.replace("\"One\"", "\"Two\""))?;
        Ok(())
    });
    let said = place.moves_back(&id).await.unwrap_err().message;
    assert_eq!(said, "It was changed just now. Try again.");
    assert_eq!(place.has(&claude).await, (1, 0));
}

/// Nobody waits any more: it goes on to its end. Another one waits its turn.
#[tokio::test]
async fn a_move_goes_on_without_whoever_asked() {
    let owners = agents([HarnessId::CLAUDE]);
    let place = place(&owners).await;
    let [claude] = owners;
    claude.has(place.works("One"));
    claude.has(place.works("Two"));
    let (is_there, there) = std::sync::mpsc::channel();
    let (goes_on, wait) = std::sync::mpsc::channel::<()>();
    claude.does(move |servers, name| {
        is_there.send(())?;
        wait.recv()?;
        servers.retain(|one| one.name != name);
        Ok(())
    });
    let core = place.core.clone();
    let request = place.move_here("One", ids(["claude"])).await;
    let asks = tokio::spawn(async move { core.handle(request).await });
    tokio::task::spawn_blocking(move || there.recv_timeout(HUNG))
        .await
        .unwrap()
        .unwrap();
    let said = place
        .moves("Two", ids(["claude"]))
        .await
        .unwrap_err()
        .message;
    assert!(said.contains("is moving right now"), "{said}");
    asks.abort();
    goes_on.send(()).unwrap();
    let ended = async {
        while claude.names() != ["Two"] || place.core.servers.moving.try_lock().is_err() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(HUNG, ended).await.unwrap();
    let tools = place.context().await.tools;
    assert_eq!((tools.len(), &*tools[0].name), (1, "One"));
}

/// What came from an agent goes back to it, and nothing more comes.
#[tokio::test]
async fn a_project_that_is_put_away_takes_no_agents_tool() {
    let [claude] = agents([HarnessId::CLAUDE]);
    let place = place(std::slice::from_ref(&claude)).await;
    claude.has(place.works("GitHub"));
    claude.has(place.works("Maps"));
    let all = || ids([HarnessId::CLAUDE]);
    let (moved, _) = place.moves("Maps", all()).await.unwrap();
    let put_away = Request::ArchiveProject {
        project_id: place.project.clone(),
        archived: true,
    };
    place.core.handle(put_away).await.unwrap();
    let refused = place.moves("GitHub", all()).await.unwrap_err();
    assert_eq!(refused.message, crate::named_projects::ARCHIVED);
    place.turns("GitHub", all(), false).await;
    let on = Request::ChangeProjectContext {
        project_id: place.project.clone(),
        change: ContextChange::TurnAgentsTool {
            name: "GitHub".into(),
            agents: all(),
            is_on: true,
        },
    };
    let refused = place.core.handle(on).await.map(|_| ()).unwrap_err();
    assert_eq!(refused.message, crate::named_projects::ARCHIVED);
    place.moves_back(&moved).await.unwrap();
    assert_eq!(place.has(&claude).await, (0, 2));
}

impl Place {
    /// The person says no in this way from another device, which has no Undo.
    async fn removes_project(&self) -> crate::CoreResult<Response> {
        let project_id = self.project.clone();
        self.core
            .handle(Request::RemoveProject { project_id })
            .await
    }
}

#[tokio::test]
async fn a_project_with_one_that_moved_is_deleted_only_where_that_is_said() {
    let owners = agents([HarnessId::CLAUDE]);
    let place = place(&owners).await;
    let [claude] = owners;
    claude.has(place.works("GitHub"));
    let (tool, _) = place.moves("GitHub", ids(["claude"])).await.unwrap();
    let why = place.removes_project().await.unwrap_err();
    assert_eq!(
        (why.code, &*why.message),
        (
            loft_protocol::ErrorCode::Conflict,
            "It has a tool that moved into it from your agents. Delete the project on its own computer."
        )
    );
    assert_eq!(place.has(&claude).await, (1, 0), "nothing went");
    // Nor when nobody can tell.
    let kits = loft_config::Paths::new(place.dir.path().join("aere")).kits_dir();
    let list = kits.join(place.project.as_str()).join("tools.json");
    let was = std::fs::read(&list).unwrap();
    std::fs::write(&list, "[").unwrap();
    let why = place.removes_project().await.unwrap_err();
    assert!(why.message.starts_with("Its tools can’t be read."));
    std::fs::write(&list, was).unwrap();
    // Nor does it go by itself from a phone. It can be off there.
    let part = Part::Tool(tool.clone());
    let why = place.sets_up(SetupChange::Remove(part.clone())).await;
    let said = "It moved here from your agents. Remove it on its own computer.";
    assert_eq!(why.unwrap_err().message, said);
    for is_on in [false, true] {
        let turn = SetupChange::Turn(part.clone(), is_on);
        place.sets_up(turn).await.unwrap();
        assert_eq!(place.context().await.tools[0].is_on, is_on);
    }
    // Back with its agent, it keeps nothing any more.
    place.moves_back(&tool).await.unwrap();
    place.removes_project().await.unwrap();
    assert_eq!(claude.names(), ["GitHub"]);
}

/// The agent of a chat is told to end, and does.
async fn is_ended(mut ends: SessionEnds) {
    let ended = async {
        while let Some(command) = ends.commands.recv().await {
            if matches!(command, SessionCommand::Shutdown) {
                return;
            }
        }
    };
    tokio::time::timeout(HUNG, ended).await.unwrap();
}

/// The windows are told that what the project has changed.
async fn is_told(told: &mut tokio::sync::broadcast::Receiver<crate::BusMsg>) {
    let is_told = async {
        loop {
            if let crate::BusMsg::Event(event) = told.recv().await.unwrap()
                && let loft_protocol::Event::ProjectContextChanged { .. } = event.event
            {
                return;
            }
        }
    };
    tokio::time::timeout(HUNG, is_told).await.unwrap();
}

fn turn_is_done(ends: &SessionEnds) {
    ends.emit(HarnessEvent::TurnCompleted {
        status: TurnStatus::Completed,
        error: None,
        usage: None,
    });
}

impl Place {
    /// How many chats have `name` still, once that is `chats`.
    async fn still(&self, name: &str, chats: Option<u32>) {
        let looks = async {
            loop {
                let still = self.context().await.agents_tools_still;
                let still = still.get(HarnessId::CLAUDE);
                if still.and_then(|names| names.get(name).copied()) == chats {
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        };
        tokio::time::timeout(HUNG, looks).await.unwrap();
    }

    /// A chat with Claude Code that is at work.
    async fn chat(&self, claude: &Owner) -> (ThreadId, SessionConfig, SessionEnds) {
        let make = Request::CreateThread {
            project_id: self.project.clone(),
            harness: HarnessId(HarnessId::CLAUDE.into()),
            title: None,
        };
        let Response::Thread { thread } = self.core.handle(make).await.unwrap() else {
            panic!("no chat");
        };
        let (cfg, ends) = self.goes_on(&thread.id, claude).await;
        (thread.id, cfg, ends)
    }

    async fn goes_on(&self, chat: &ThreadId, claude: &Owner) -> (SessionConfig, SessionEnds) {
        self.send(chat).await;
        let started = async {
            loop {
                if let Some(started) = claude.1.lock().unwrap().chats.pop() {
                    return started;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        };
        let (cfg, ends) = tokio::time::timeout(HUNG, started).await.unwrap();
        ends.emit(HarnessEvent::SessionReady {
            native_session_id: "its-own".into(),
            model: None,
            slash_commands: vec![],
            models: vec![],
        });
        (cfg, ends)
    }

    async fn is_idle(&self, chat: &ThreadId) {
        wait_for(&self.core, chat, |t, _| t.status == ThreadStatus::Idle).await;
    }
}

#[tokio::test]
async fn an_open_chat_goes_without_it_as_soon_as_it_is_done() {
    let owners = agents([HarnessId::CLAUDE]);
    let place = place(&owners).await;
    let [claude] = owners;
    claude.has(place.works("GitHub"));
    let (chat, cfg, ends) = place.chat(&claude).await;
    let (_other, _, other_ends) = place.chat(&claude).await;
    assert!(cfg.given.without.is_empty());

    // Both are at work, and have it until they are done.
    let mut told = place.core.subscribe();
    place.turns("GitHub", ids(["claude"]), false).await;
    // (Once for the change, once when it is known who isn't done.)
    is_told(&mut told).await;
    is_told(&mut told).await;
    place.still("GitHub", Some(2)).await;
    turn_is_done(&ends);
    is_ended(ends).await;
    is_told(&mut told).await;
    place.still("GitHub", Some(1)).await;

    // One whose process goes by itself has nothing any more either.
    drop(other_ends);
    is_told(&mut told).await;
    place.still("GitHub", None).await;
    let (cfg, ends) = place.goes_on(&chat, &claude).await;
    assert_eq!(cfg.given.without, ["GitHub"]);

    // One with nothing to do has it again with its next message.
    turn_is_done(&ends);
    place.is_idle(&chat).await;
    place.turns("GitHub", ids(["claude"]), true).await;
    is_ended(ends).await;
    let (cfg, _ends) = place.goes_on(&chat, &claude).await;
    assert!(cfg.given.without.is_empty());
}

#[tokio::test]
async fn an_open_chat_follows_one_that_moves() {
    let owners = agents([HarnessId::CLAUDE]);
    let place = place(&owners).await;
    let [claude] = owners;
    claude.has(place.works("GitHub"));
    let (chat, _, ends) = place.chat(&claude).await;
    turn_is_done(&ends);
    place.is_idle(&chat).await;
    let (tool, _) = place.moves("GitHub", ids(["claude"])).await.unwrap();
    is_ended(ends).await;

    // One at work isn't cut off.
    let (_, mut ends) = place.goes_on(&chat, &claude).await;
    place.moves_back(&tool).await.unwrap();
    place
        .core
        .rest_all(&HarnessId(HarnessId::CLAUDE.into()))
        .await;
    while let Ok(command) = ends.commands.try_recv() {
        assert!(!matches!(command, SessionCommand::Shutdown), "cut off");
    }
    turn_is_done(&ends);
    is_ended(ends).await;
}
