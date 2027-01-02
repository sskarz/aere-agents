// Changed for Aere Agents: new here.
//! The tools that the person's agents have for every chat: off in one project, and moved into it and back.

use super::given_tests::given;
use super::tools_tests::tool;
use super::*;
use crate::settings::project_card::Page;
use loft_protocol::{
    AgentHas, AgentItem, AgentPhase, AgentPlugin, AgentServer, AgentSkill, AgentsTool, AgentsTools,
    HarnessId, LeftOut, LeftOutBy,
};
use std::collections::HashMap;

/// What the agents' own settings have.
#[derive(Default)]
pub(super) struct Shared {
    found: AgentsTools,
    /// Everything the agents have, and how often that was looked at.
    has: HashMap<HarnessId, AgentHas>,
    looks: usize,
    /// Why nothing moves.
    refuses: Option<&'static str>,
    /// The line to the engine breaks at a move.
    is_lost: bool,
    left: Vec<String>,
}

fn ids<const N: usize>(ids: [&str; N]) -> Vec<HarnessId> {
    ids.map(|id| HarnessId(id.into())).into()
}

fn has(name: &str, agents: Vec<HarnessId>) -> AgentsTool {
    AgentsTool {
        name: name.into(),
        agents,
        always: Vec::new(),
        seen: format!("{name} as it was"),
        obstacle: None,
    }
}

/// GitHub, which two of them have, and one that can't move.
fn agents_have() -> Kept {
    let mut kept = given("", &[], &[]);
    let maps = AgentsTool {
        obstacle: Some("it needs a sign-in.".into()),
        always: ids(["antigravity"]),
        ..has("Maps", ids(["antigravity"]))
    };
    kept.shared.found = AgentsTools {
        tools: vec![has("GitHub", ids(["claude", "codex"])), maps],
        unread: ids(["opencode"]),
    };
    kept
}

/// Two servers called GitHub, a plugin and a skill that one agent has. OpenCode can't be read.
fn agents_bring() -> Kept {
    let mut kept = given("", &[], &[]);
    let of = |agent: &str| AgentHas {
        phase: AgentPhase::Ready,
        ..AgentHas::of(HarnessId(agent.into()))
    };
    let server = |name: &str, is_on| AgentServer {
        name: name.into(),
        title: name.into(),
        is_on,
        ..Default::default()
    };
    let goes = |name: &str| {
        let item = AgentItem::Server { name: name.into() };
        (item, LeftOut::of_servers([name]))
    };
    let mut claude = of(HarnessId::CLAUDE);
    claude.servers = vec![server("GitHub", true), server("Off", false)];
    claude.plugins = vec![AgentPlugin {
        id: "tidy@market".into(),
        slug: "tidy".into(),
        title: "Tidy".into(),
        is_on: true,
        ..Default::default()
    }];
    claude.skills = vec![AgentSkill {
        name: "letters".into(),
        folder: "/skills/letters".into(),
        ..Default::default()
    }];
    let (tidy, letters) = (
        AgentItem::Plugin {
            id: "tidy@market".into(),
        },
        AgentItem::Skill {
            folder: "/skills/letters".into(),
        },
    );
    claude.parts = vec![
        goes("GitHub"),
        goes("Off"),
        (tidy, LeftOut::of_plugins(["tidy@market"])),
        (letters, LeftOut::of_skills(["letters"])),
    ];
    let mut codex = of(HarnessId::CODEX);
    codex.servers = vec![server("github", true)];
    codex.parts = vec![goes("github")];
    // (It loads its own whatever is said here.)
    let mut antigravity = of(HarnessId::ANTIGRAVITY);
    antigravity.servers = vec![server("Maps", true)];
    let mut opencode = of(HarnessId::OPENCODE);
    opencode.phase = AgentPhase::Failed {
        why: "It didn’t answer.".into(),
    };
    let all = [claude, codex, antigravity, opencode];
    kept.shared.has = all.map(|has| (has.agent.clone(), has)).into();
    kept
}

impl Kept {
    pub(super) fn shares(&mut self, request: &Request) -> Result<Response, ErrorBody> {
        if let Some(why) = self.shared.refuses
            && matches!(
                request,
                Request::MoveToolHere { .. } | Request::MoveToolBack { .. }
            )
        {
            return Err(ErrorBody::new(ErrorCode::Conflict, why));
        }
        if self.shared.is_lost && matches!(request, Request::MoveToolHere { .. }) {
            return Err(ErrorBody::new(
                ErrorCode::Internal,
                "lost the line to aere-agentsd",
            ));
        }
        let (tools, own) = (&mut self.shared.found.tools, &mut self.context.tools);
        let tool_id = match request {
            Request::LookAtAgent { agent, .. } => {
                self.shared.looks += 1;
                let has = self.shared.has.get(agent).cloned();
                let missing = || AgentHas {
                    phase: AgentPhase::Missing,
                    ..AgentHas::of(agent.clone())
                };
                let has = Box::new(has.unwrap_or_else(missing));
                return Ok(Response::AgentHas { has });
            }
            Request::AgentsTools { .. } => {
                let found = self.shared.found.clone();
                return Ok(Response::AgentsTools { found });
            }
            Request::MoveToolHere {
                name, agents, seen, ..
            } => {
                let at = (tools.iter()).position(|tool| tool.name == *name);
                let it = tools.remove(at.unwrap());
                assert_eq!((&it.agents, &it.seen), (agents, seen));
                own.push(loft_protocol::ProjectTool {
                    moved_from: agents.clone(),
                    ..tool(name)
                });
                name.to_lowercase()
            }
            Request::MoveToolBack { tool_id, .. } => {
                let Some(at) = own.iter().position(|tool| tool.id == *tool_id) else {
                    return Err(ErrorBody::new(ErrorCode::NotFound, "no such tool"));
                };
                let tool = own.remove(at);
                tools.push(has(&tool.name, tool.moved_from));
                tool_id.clone()
            }
            _ => unreachable!(),
        };
        let left = self.shared.left.clone();
        Ok(Response::ToolMoved { tool_id, left })
    }

    pub(super) fn turns_agents(&mut self, parts: &LeftOutBy, is_on: bool) {
        for (agent, part) in parts {
            let off = self.context.agents_off.entry(agent.clone()).or_default();
            match is_on {
                true => off.remove(part),
                false => off.add(part),
            }
        }
    }
}

/// The agents whose chats in the project go without something.
fn off(engine: &Engine) -> Vec<(String, LeftOut)> {
    let off = engine.borrow().context.agents_off.clone();
    let off = off.into_iter().filter(|(_, part)| !part.is_empty());
    off.map(|(agent, part)| (agent.0, part)).collect()
}

impl Shown<'_> {
    /// From the marketplace, as a person goes.
    fn adds_one(&mut self) {
        self.clicks("tab Context");
        self.clicks("marketplace tile");
        self.settles();
        self.clicks("own tool");
        self.settles();
        assert!(self.sees("add a tool") && !self.sees("market"));
    }
}

/// What the agents have is read when the page that shows it is opened, and not for any other.
#[gpui::test]
fn one_from_the_agents_is_off_in_this_project(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(agents_bring());
    app.sets_up(Page::General);
    app.clicks("page Folders");
    app.settles();
    assert_eq!(engine.borrow().shared.looks, 0);
    app.clicks("page Tools and skills");
    app.settles();
    assert_eq!(engine.borrow().shared.looks, 4, "each agent once");
    // (What is off in Settings doesn't come along, and one agent loads its own whatever is said here.)
    assert!(app.sees("turn GitHub") && app.sees("turn Tidy") && app.sees("turn letters"));
    assert!(!app.sees("turn Off") && !app.sees("turn Maps") && !app.sees("turn github"));
    assert!(app.sees("Aere couldn’t read what OpenCode has."));
    app.clicks("turn GitHub");
    let both = [
        ("claude".to_owned(), LeftOut::of_servers(["GitHub"])),
        ("codex".to_owned(), LeftOut::of_servers(["github"])),
    ];
    assert_eq!(off(&engine), both);
    app.settles();
    app.clicks("turn GitHub");
    assert!(off(&engine).is_empty());
    assert_eq!(engine.borrow().shared.looks, 4, "a switch reads nothing");

    engine.borrow_mut().refuses = true;
    app.settles();
    app.clicks("turn GitHub");
    app.settles();
    assert!(off(&engine).is_empty() && app.sees("why not"));
}

/// In the Context tab each has a picture, and a press brings a switch for each of its agents.
#[gpui::test]
fn one_from_the_agents_is_off_for_one_agent(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(agents_bring());
    app.clicks("tab Context");
    app.settles();
    for there in [
        "agents plugin GitHub",
        "agents plugin Tidy",
        "agents plugin Maps",
        "agents skill letters",
    ] {
        assert!(app.sees(there), "{there}");
    }
    assert!(!app.sees("agents plugin Off") && !app.sees("agents card"));
    app.clicks("agents plugin GitHub");
    app.settles();
    assert!(app.sees("agents card") && app.sees("open in settings"));
    app.clicks("turn GitHub for codex");
    app.settles();
    assert_eq!(
        off(&engine),
        [("codex".to_owned(), LeftOut::of_servers(["github"]))]
    );
    assert!(
        app.sees("agents card"),
        "the other one's switch may be next"
    );
    app.cx.simulate_keystrokes("escape");
    app.settles();
    assert!(!app.sees("agents card"));

    // One that nobody can leave out has none.
    app.clicks("agents plugin Maps");
    app.settles();
    assert!(app.sees("agents card") && !app.sees("turn Maps for antigravity"));
}

#[gpui::test]
fn one_from_the_agents_moves_here_and_back(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(agents_have());
    let (said, _heard) = app.hears_what_is_said();
    app.adds_one();
    assert!(app.sees("move GitHub") && !app.sees("move Maps"));
    app.clicks("move GitHub");
    app.settles();
    assert!(!app.sees("add a tool") && app.sees("undo move"));
    app.is_given();
    assert!(app.sees("tool GitHub"));

    app.clicks("undo move");
    app.settles();
    app.is_given();
    assert!(!app.sees("tool GitHub") && !app.sees("undo move"));
    let there = engine.borrow().shared.found.tools[1].clone();
    assert_eq!(there, has("GitHub", ids(["claude", "codex"])));
    let told = [
        "Moving GitHub back to Claude Code and Codex…",
        "GitHub is back in Claude Code and Codex, for every chat.",
    ];
    assert_eq!(*said.borrow(), told);
}

/// From its menu, long after. What moved is in the other list then.
#[gpui::test]
fn a_tool_s_menu_moves_it_back(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let mut kept = agents_have();
    let mut moved = tool("Notes");
    moved.moved_from = ids(["codex"]);
    kept.context.tools = vec![moved, tool("Discord")];
    let engine = app.has_made(kept);
    app.sets_up(Page::Tools);
    asked(&engine);
    app.clicks("options Notes");
    app.cx.simulate_keystrokes("up up enter");
    app.settles();
    let moves = asked(&engine);
    assert!(
        matches!(&moves[..], [Request::MoveToolBack { tool_id, .. }, ..] if tool_id == "notes"),
        "{moves:?}"
    );
    app.is_given();
    app.settles();
    assert!(!app.sees("options Notes") && app.sees("options Discord"));
}

#[gpui::test]
fn one_that_isnt_moved_says_why_on_its_row(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(agents_have());
    let (said, _heard) = app.hears_what_is_said();
    engine.borrow_mut().shared.refuses = Some("It didn’t start from here.");
    app.adds_one();
    app.clicks("move GitHub");
    app.settles();
    assert!(app.sees("add a tool") && app.sees("why GitHub"));
    assert!(said.borrow().is_empty());

    // Closed meanwhile, the card can't say it.
    built::is_on_its_way();
    app.clicks("move GitHub");
    app.clicks("cancel add");
    app.settles();
    built::arrives();
    app.settles();
    assert!(!app.sees("add a tool"));
    let why = "GitHub wasn’t moved. It didn’t start from here.";
    assert_eq!(*said.borrow(), [why]);

    // Moved, but not for every chat.
    engine.borrow_mut().shared.refuses = None;
    engine.borrow_mut().shared.left = vec!["Codex still has it.".into()];
    app.clicks("marketplace tile");
    app.settles();
    app.clicks("own tool");
    app.settles();
    app.clicks("move GitHub");
    app.settles();
    let left = "Moved GitHub here, but one agent kept it. Codex still has it.";
    assert_eq!(said.borrow().last().unwrap(), left);
    assert!(!app.sees("undo move"));
}

/// The list comes after the card: a press that was meant for what was there before moves nothing.
#[gpui::test]
fn a_press_that_comes_too_soon_moves_nothing(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(agents_have());
    app.adds_one();
    app.clicks("cancel add");
    app.settles();
    let store = app.store.clone();
    built::is_on_its_way();
    app.cx.update(|window, cx| {
        crate::project::shared::open_add_card(&store, &ProjectId("p".into()), window, cx);
    });
    app.settles();
    built::arrives();
    app.draws();
    asked(&engine);
    app.clicks("move GitHub");
    assert!(asked(&engine).is_empty());
    app.settles();
    app.clicks("move GitHub");
    assert!(matches!(asked(&engine)[0], Request::MoveToolHere { .. }));
}

#[gpui::test]
fn a_new_one_is_set_up_from_the_same_card(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_made(agents_have());
    app.adds_one();
    app.clicks("set up a tool");
    app.settles();
    assert!(app.sees("save tool") && !app.sees("add a tool"));
}

/// The card goes slowly, and hears meanwhile how the move went: that closes nothing behind it, and is said in the window.
#[gpui::test]
fn a_card_that_goes_closes_once(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(agents_have());
    let (said, _heard) = app.hears_what_is_said();
    app.cx.update(|_, cx| cx.set_reduce_motion(false));
    app.sets_up(Page::Tools);
    let store = app.store.clone();
    app.cx.update(|window, cx| {
        crate::project::shared::open_add_card(&store, &ProjectId("p".into()), window, cx);
    });
    app.settles();
    engine.borrow_mut().shared.refuses = Some("It didn’t start from here.");
    built::is_on_its_way();
    app.clicks("move GitHub");
    app.clicks("cancel add");
    app.draws();
    built::arrives();
    app.draws();
    app.settles();
    assert!(!app.sees("add a tool") && app.sees("project settings"));
    let why = "GitHub wasn’t moved. It didn’t start from here.";
    assert_eq!(*said.borrow(), [why]);
}

/// Nobody knows how it went: nothing is said of it, and it can be tried again.
#[gpui::test]
fn a_move_whose_engine_went_away_says_nothing(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(agents_have());
    let (said, _heard) = app.hears_what_is_said();
    engine.borrow_mut().shared.is_lost = true;
    app.adds_one();
    app.clicks("move GitHub");
    app.settles();
    assert!(app.sees("add a tool") && !app.sees("why GitHub"));
    engine.borrow_mut().shared.is_lost = false;
    app.clicks("move GitHub");
    app.settles();
    assert!(app.sees("undo move"));
    assert!(said.borrow().is_empty());
}
