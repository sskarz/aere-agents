// Changed for Aere Agents: new here.
//! Settings ▸ Plugins & Skills, as the person goes through it. A stand-in answers for the engine.

use super::*;
use crate::agent_plugins::TOLD;
use loft_protocol::{
    AgentBrings, AgentBusy, AgentChange, AgentChanged, AgentExtra, AgentHas, AgentInside,
    AgentItem, AgentPackage, AgentPhase, AgentPlugin, AgentPluginAt, AgentPluginHas,
    AgentPluginPage, AgentRead, AgentServer, AgentSkill, AgentUse, ErrorCode, ExtraKind,
    PluginCard, PluginsFound, ServerState,
};

type Said = Rc<RefCell<Agents>>;

/// What the stand-in for the engine says on this page.
#[derive(Default)]
struct Agents {
    has: HashMap<HarnessId, AgentHas>,
    looks: Vec<(HarnessId, AgentRead)>,
    changes: Vec<(HarnessId, AgentChange)>,
    /// To the next change, if not just that it is done.
    to_change: Option<Result<AgentChanged, &'static str>>,
    signs_in: Vec<AgentItem>,
    page: AgentPluginPage,
    /// The pages that are open.
    open: Vec<(String, AgentPluginAt)>,
    found: PluginsFound,
}

impl Agents {
    fn answers(&mut self, body: &Request) -> Option<Result<Response, ErrorBody>> {
        Some(Ok(match body {
            Request::LookAtAgent { agent, read } => {
                self.looks.push((agent.clone(), *read));
                let has = self.has.get(agent).cloned();
                let has = has.unwrap_or_else(|| in_phase(agent.as_str(), AgentPhase::Missing));
                Response::AgentHas { has: Box::new(has) }
            }
            Request::ChangeAgent { agent, change } => {
                self.changes.push((agent.clone(), change.clone()));
                match self.to_change.take() {
                    None => Response::AgentChanged {
                        done: AgentChanged::default(),
                    },
                    Some(Ok(done)) => Response::AgentChanged { done },
                    Some(Err(why)) => return Some(Err(ErrorBody::new(ErrorCode::Conflict, why))),
                }
            }
            Request::SignInForAgent { item, .. } => {
                self.signs_in.push(item.clone());
                Response::Ok
            }
            Request::OpenAgentPlugin { look, at } => {
                self.open.push((look.clone(), at.clone()));
                Response::AgentPluginPage {
                    page: Box::new(self.page.clone()),
                }
            }
            Request::AgentPluginPage { .. } => Response::AgentPluginPage {
                page: Box::new(self.page.clone()),
            },
            Request::CloseAgentPlugin { look } => {
                self.open.retain(|(open, _)| open != look);
                Response::Ok
            }
            Request::FindAgentPlugins { .. } => Response::PluginsFound {
                found: self.found.clone(),
            },
            Request::FindAgentPackage { name } => Response::AgentPackage {
                package: AgentPackage {
                    id: format!("{name}@1.0.0"),
                    name: name.clone(),
                    version: "1.0.0".into(),
                    ..Default::default()
                },
            },
            _ => return None,
        }))
    }
}

fn in_phase(id: &str, phase: AgentPhase) -> AgentHas {
    AgentHas {
        phase,
        ..AgentHas::of(agent(id))
    }
}

const TIDY: &str = "tidy@market";

fn tidy() -> AgentItem {
    AgentItem::Plugin { id: TIDY.into() }
}

fn letters() -> AgentItem {
    AgentItem::Skill {
        folder: "/home/me/.claude/skills/letters".into(),
    }
}

/// Claude Code with one of each.
fn claude_has() -> AgentHas {
    let server = |name: &str, state| AgentServer {
        name: name.into(),
        title: name.into(),
        is_on: true,
        is_own: true,
        is_remote: true,
        state,
        ..Default::default()
    };
    AgentHas {
        plugins: vec![AgentPlugin {
            id: TIDY.into(),
            slug: "tidy".into(),
            title: "Tidy".into(),
            summary: "Tidies up. And more".into(),
            is_on: true,
            ..Default::default()
        }],
        servers: vec![
            server("Files", ServerState::Connected),
            server("Mail", ServerState::NeedsSignIn),
        ],
        skills: vec![AgentSkill {
            name: "letters".into(),
            folder: "/home/me/.claude/skills/letters".into(),
            shared_with: vec![agent("codex")],
            is_on: Some(true),
            ..Default::default()
        }],
        extras: vec![AgentExtra {
            kind: ExtraKind::Instructions,
            key: "CLAUDE.md".into(),
            name: "CLAUDE.md".into(),
            file: Some("/home/me/.claude/CLAUDE.md".into()),
            ..Default::default()
        }],
        ..in_phase(HarnessId::CLAUDE, AgentPhase::Ready)
    }
}

/// Settings ▸ Plugins & Skills, open on Claude Code.
fn page(cx: &mut TestAppContext) -> (Shown<'_>, Said) {
    let mut app = Shown::new(cx);
    let engine = app.has_engine();
    let said = Rc::new(RefCell::new(Agents::default()));
    let claude = claude_has();
    (said.borrow_mut().has).insert(claude.agent.clone(), claude);
    let answers = said.clone();
    app.store.update(app.cx, |store, _| {
        let others = store.stand_in.take().unwrap();
        store.stand_in = Some(Rc::new(move |body| {
            let answer = answers.borrow_mut().answers(body);
            answer.unwrap_or_else(|| others(body))
        }));
    });
    let usual = NONE.map(|(id, _)| (id, READY));
    app.finds(&engine, usual);
    app.settings(Section::Plugins);
    app.lets_time_pass();
    (app, said)
}

impl Shown<'_> {
    fn lets_time_pass(&mut self) {
        self.draws();
        self.cx
            .executor()
            .advance_clock(std::time::Duration::from_secs(1));
        self.draws();
    }

    /// The engine says that `id` has something else now.
    fn agent_has(&mut self, said: &Said, has: AgentHas) {
        let agent = has.agent.clone();
        said.borrow_mut().has.insert(agent.clone(), has);
        self.store.update(self.cx, |_, cx| {
            cx.emit(crate::store::StoreEvent::AgentHasChanged { agent });
        });
        self.lets_time_pass();
    }

    /// Takes entry number `at` of the menu behind the "···" of a row.
    fn picks_option(&mut self, menu: &'static str, at: usize) {
        self.clicks(menu);
        for _ in 0..=at {
            self.cx.simulate_keystrokes("down");
        }
        self.cx.simulate_keystrokes("enter");
        self.lets_time_pass();
    }
}

fn changes(said: &Said) -> Vec<AgentChange> {
    let all = std::mem::take(&mut said.borrow_mut().changes);
    all.into_iter().map(|(_, change)| change).collect()
}

#[gpui::test]
fn each_agent_has_a_page_with_what_it_has(cx: &mut TestAppContext) {
    let (mut app, said) = page(cx);
    let first = (agent(HarnessId::CLAUDE), AgentRead::Again);
    assert_eq!(said.borrow().looks, [first], "nobody asked for the others");
    for there in [
        "agent tab claude",
        "agent tab codex",
        "agent tab antigravity",
        "agent tab opencode",
        "turn Tidy",
        "turn Files",
        "act on Mail",
        "turn letters",
        "row file /home/me/.claude/CLAUDE.md",
    ] {
        assert!(app.sees(there), "{there}");
    }
    // (The instructions are only opened.)
    assert!(!app.sees("options CLAUDE.md") && !app.sees("agent notice"));
    app.clicks("act on Mail");
    assert_eq!(
        said.borrow().signs_in,
        [AgentItem::Server {
            name: "Mail".into()
        }]
    );

    app.clicks("agent tab codex");
    app.lets_time_pass();
    assert_eq!(said.borrow().looks.last().unwrap().0, agent("codex"));
    assert!(app.sees("agent notice") && app.sees("to agents") && !app.sees("turn Tidy"));
    let why = AgentPhase::Failed {
        why: "It didn’t answer.".into(),
    };
    app.agent_has(&said, in_phase(HarnessId::CODEX, why));
    let count = said.borrow().looks.len();
    app.clicks("ask agent again");
    assert_eq!(
        said.borrow().looks[count..],
        [(agent("codex"), AgentRead::Again)]
    );
}

#[gpui::test]
fn a_switch_and_a_question_change_the_agent_s_settings(cx: &mut TestAppContext) {
    let (mut app, said) = page(cx);
    app.clicks("turn Tidy");
    app.clicks("turn letters");
    let off = |item| AgentChange::Turn { item, is_on: false };
    assert_eq!(changes(&said), [off(tidy()), off(letters())]);
    assert!(!app.sees("agent plugin page"), "a switch opens nothing");

    // What is only in the settings is asked about: Details, then Remove.
    app.picks_option("options Tidy", 1);
    assert!(app.sees("row server Files") && !app.sees("turn Tidy"));
    assert!(changes(&said).is_empty());
    app.clicks("say no");
    app.lets_time_pass();
    assert!(app.sees("turn Tidy"));
    app.picks_option("options Tidy", 1);
    app.clicks("say yes");
    assert_eq!(changes(&said), [AgentChange::Remove { item: tidy() }]);
}

#[gpui::test]
fn what_went_to_the_trash_can_be_had_back(cx: &mut TestAppContext) {
    let (mut app, said) = page(cx);
    let trashed = || AgentChanged {
        trashed: Some("one".into()),
        ..AgentChanged::default()
    };
    said.borrow_mut().to_change = Some(Ok(trashed()));
    app.clicks("row skill /home/me/.claude/skills/letters");
    app.cx.simulate_keystrokes("backspace");
    app.lets_time_pass();
    assert_eq!(changes(&said), [AgentChange::Remove { item: letters() }]);
    app.clicks("undo trash");
    app.lets_time_pass();
    let back = AgentChange::PutBack {
        trashed: "one".into(),
    };
    assert_eq!(changes(&said), [back]);
    assert!(!app.sees("undo trash"));
}

#[gpui::test]
fn one_s_own_server_is_typed_and_what_is_wrong_is_said_there(cx: &mut TestAppContext) {
    let (mut app, said) = page(cx);
    app.picks_option("add your own", 0);
    app.cx.simulate_input("notes");
    app.clicks("form field 1");
    app.cx.simulate_input("https://notes.example.com/mcp");
    said.borrow_mut().to_change = Some(Err("Claude Code already has one called notes."));
    app.clicks("send form");
    app.lets_time_pass();
    let add = AgentChange::AddServer {
        name: "notes".into(),
        target: "https://notes.example.com/mcp".into(),
    };
    assert_eq!(changes(&said), std::slice::from_ref(&add));
    assert!(app.sees("form problem"), "and what was typed stays");
    app.clicks("send form");
    app.lets_time_pass();
    assert_eq!(changes(&said), [add]);
    assert!(!app.sees("form field 0"));

    app.picks_option("add your own", 2);
    app.cx.simulate_input("owner/name");
    app.cx.simulate_keystrokes("enter");
    app.lets_time_pass();
    let add = AgentChange::AddMarketplace {
        repo: "owner/name".into(),
    };
    assert_eq!(changes(&said), [add]);
}

fn use_of(id: &str, inside: AgentInside) -> AgentUse {
    AgentUse {
        agent: agent(id),
        phase: AgentPhase::Ready,
        plugin: None,
        is_on: false,
        has_update: false,
        is_offered: true,
        is_busy: false,
        inside: Some(inside),
        seen: 7,
    }
}

/// From the marketplace, and only as it was shown.
#[gpui::test]
fn a_plugin_is_added_once_the_person_could_see_what_it_does(cx: &mut TestAppContext) {
    let (mut app, said) = page(cx);
    let card: PluginCard = serde_json::from_value(serde_json::json!({
        "id": "maps@market", "name": "Maps", "description": "Finds the way",
    }))
    .unwrap();
    {
        let mut said = said.borrow_mut();
        said.found.cards = vec![card];
        said.found.count = 1;
        said.page.name = "Maps".into();
        said.page.uses = vec![
            use_of(HarnessId::CLAUDE, AgentInside::Loading),
            use_of(HarnessId::CODEX, AgentInside::Loading),
        ];
    }
    app.clicks("open marketplace");
    app.lets_time_pass();
    assert!(app.sees("search agent plugins"));
    app.clicks("plugin Maps");
    app.lets_time_pass();
    let at = AgentPluginAt::Card {
        id: "maps@market".into(),
        agent: Some(agent(HarnessId::CLAUDE)),
    };
    let look = said.borrow().open[0].clone();
    assert_eq!(look.1, at);
    assert!(app.sees("agent plugin page"));
    app.clicks("add to Claude Code");
    assert!(changes(&said).is_empty(), "its files aren't here yet");

    {
        let mut said = said.borrow_mut();
        said.page.uses[0].inside = Some(AgentInside::Ready);
        said.page.inside = vec![AgentPluginHas {
            agents: vec![agent(HarnessId::CLAUDE)],
            brings: "1 hook".into(),
            times: Some("when a chat starts".into()),
            runs: vec!["./start".into()],
            ..Default::default()
        }];
    }
    app.agent_has(&said, claude_has());
    assert!(app.sees("see what it runs") && !app.sees("what it runs"));
    app.clicks("see what it runs");
    app.lets_time_pass();
    assert!(app.sees("what it runs"));
    app.clicks("add to Claude Code");
    let add = AgentChange::AddLooked {
        look: look.0,
        seen: 7,
    };
    assert_eq!(said.borrow().changes, [(agent(HarnessId::CLAUDE), add)]);

    // What was fetched for the page goes with it.
    app.clicks("settings page back");
    app.lets_time_pass();
    assert!(said.borrow().open.is_empty() && app.sees("search agent plugins"));
    app.clicks("settings page back");
    app.lets_time_pass();
    assert!(app.sees("turn Tidy"));
}

/// It starts a server and has no scripts: that is told once, with how it is
/// started.
#[gpui::test]
fn a_plugin_with_one_server_says_how_that_is_started(cx: &mut TestAppContext) {
    let (mut app, said) = page(cx);
    said.borrow_mut().page.inside = vec![AgentPluginHas {
        agents: vec![agent(HarnessId::CLAUDE)],
        brings: "1 tool".into(),
        runs: vec!["Notes: npx -y notes".into()],
        ..Default::default()
    }];
    let mut has = claude_has();
    has.plugins[0].update = Some("2.0".into());
    app.agent_has(&said, has);
    app.clicks("act on Tidy");
    app.lets_time_pass();
    assert!(app.sees("agent plugin page") && app.sees("see what it runs"));
    app.clicks("see what it runs");
    app.lets_time_pass();
    assert!(app.sees("what it runs"));
}

/// One that is being removed or updated is marked, and nothing is asked twice.
#[gpui::test]
fn a_newer_version_is_looked_at_first(cx: &mut TestAppContext) {
    let (mut app, said) = page(cx);
    let mut has = claude_has();
    has.plugins[0].update = Some("2.0".into());
    app.agent_has(&said, has.clone());
    app.clicks("act on Tidy");
    app.lets_time_pass();
    let at = AgentPluginAt::Own {
        agent: agent(HarnessId::CLAUDE),
        id: TIDY.into(),
    };
    assert_eq!(said.borrow().open[0].1, at);
    assert!(changes(&said).is_empty() && app.sees("agent plugin page"));
    app.clicks("settings page back");
    app.lets_time_pass();
    has.busy = vec![AgentBusy::Updating { item: tidy() }];
    app.agent_has(&said, has);
    app.clicks("act on Tidy");
    app.lets_time_pass();
    assert!(!app.sees("agent plugin page"));
}

/// What was said at the window's edge since it was asked last.
fn told() -> Vec<String> {
    TOLD.take()
}

/// Its page is closed in the engine, however the person leaves it.
#[gpui::test]
fn a_plugin_s_page_goes_with_the_settings(cx: &mut TestAppContext) {
    let (mut app, said) = page(cx);
    app.picks_option("options Tidy", 0);
    assert!(app.sees("agent plugin page"));
    assert_eq!(said.borrow().open.len(), 1);
    app.settings(Section::Agents);
    app.lets_time_pass();
    assert!(said.borrow().open.is_empty());

    // Also while the engine still opens it.
    app.settings(Section::Plugins);
    app.lets_time_pass();
    crate::items::built::is_on_its_way();
    app.picks_option("options Tidy", 0);
    app.settings(Section::Agents);
    crate::items::built::arrives();
    app.lets_time_pass();
    assert!(said.borrow().open.is_empty());
}

#[gpui::test]
fn the_keys_of_a_row_are_not_those_of_its_switch(cx: &mut TestAppContext) {
    let (mut app, said) = page(cx);
    let letters_row = "row skill /home/me/.claude/skills/letters";
    app.clicks(letters_row);
    app.cx.simulate_keystrokes("tab backspace");
    app.lets_time_pass();
    assert!(changes(&said).is_empty(), "its switch has them");
    app.clicks(letters_row);
    app.cx.simulate_keystrokes("up up up backspace");
    app.lets_time_pass();
    // Tidy, which is asked about. Esc leaves it, and gives the keys back.
    assert!(app.sees("say yes") && !app.sees("turn Tidy"));
    app.cx.simulate_keystrokes("escape");
    app.lets_time_pass();
    assert!(app.sees("turn Tidy") && !app.sees("say yes"));
    app.cx.simulate_keystrokes("backspace");
    app.lets_time_pass();
    assert!(app.sees("say yes") && changes(&said).is_empty());
    app.clicks("say yes");
    app.lets_time_pass();
    assert_eq!(changes(&said), [AgentChange::Remove { item: tidy() }]);
    // The next one has them now, and a key that is held down counts once.
    app.cx.simulate_keystrokes("down down");
    let held = |is_held| gpui_kit::KeyDownEvent {
        keystroke: gpui_kit::Keystroke::parse("backspace").unwrap(),
        is_held,
        prefer_character_input: false,
    };
    app.cx.simulate_event(held(true));
    app.lets_time_pass();
    assert!(changes(&said).is_empty());
    let let_go = gpui_kit::KeyUpEvent {
        keystroke: held(false).keystroke,
    };
    app.cx.simulate_event(let_go);
    app.cx.simulate_event(held(false));
    app.lets_time_pass();
    assert_eq!(changes(&said), [AgentChange::Remove { item: letters() }]);
    // What went wrong is said once, as the engine says it.
    told();
    let why = "letters couldn’t be moved to the Trash: it is full.";
    said.borrow_mut().to_change = Some(Err(why));
    app.clicks(letters_row);
    app.cx.simulate_keystrokes("backspace");
    app.lets_time_pass();
    assert_eq!(told(), [why]);
}

#[gpui::test]
fn a_form_gives_the_keys_back(cx: &mut TestAppContext) {
    let (mut app, said) = page(cx);
    app.picks_option("add your own", 0);
    assert!(app.sees("form field 0"));
    app.cx.simulate_keystrokes("escape");
    app.lets_time_pass();
    assert!(!app.sees("form field 0"));
    // Return opens the menu again.
    app.cx.simulate_keystrokes("enter");
    app.lets_time_pass();
    app.cx.simulate_keystrokes("down down down enter");
    app.lets_time_pass();
    assert!(app.sees("form field 0") && !app.sees("form field 1"));
    app.cx.simulate_input("owner/name");
    told();
    let done = AgentChanged {
        said: Some("Added owner/name.".into()),
        ..Default::default()
    };
    said.borrow_mut().to_change = Some(Ok(done));
    // (From the button, not the field.)
    app.clicks("send form");
    app.lets_time_pass();
    assert_eq!(told(), ["Added owner/name."]);
    assert_eq!(changes(&said).len(), 1);
    app.cx.simulate_keystrokes("enter");
    app.lets_time_pass();
    app.cx.simulate_keystrokes("down enter");
    app.lets_time_pass();
    assert!(app.sees("form field 1"), "+ has the keys again");
    app.cx.simulate_keystrokes("escape");
    // Another agent's page doesn't show what was begun on this one.
    app.picks_option("add your own", 0);
    app.clicks("agent tab codex");
    app.lets_time_pass();
    assert!(!app.sees("form field 0"));
}

/// The file is on the computer that the engine is on.
#[gpui::test]
fn the_instructions_of_another_computer_are_not_opened(cx: &mut TestAppContext) {
    let (mut app, _said) = page(cx);
    (app.store).update(app.cx, |store, _| store.remote = Some("shed".into()));
    app.settings(Section::Plugins);
    app.lets_time_pass();
    // (It would be made here.)
    app.clicks("row file /home/me/.claude/CLAUDE.md");
    app.lets_time_pass();
    assert!(!std::path::Path::new("/home/me/.claude/CLAUDE.md").exists());
    assert_eq!(told(), [""; 0]);
}

/// Return opens the first one that is found, unless the person left meanwhile.
#[gpui::test]
fn return_opens_the_first_card_only_where_it_was_pressed(cx: &mut TestAppContext) {
    let (mut app, said) = page(cx);
    let card: PluginCard = serde_json::from_value(serde_json::json!({
        "id": "maps@market", "name": "Maps", "description": "Finds the way",
    }))
    .unwrap();
    said.borrow_mut().found.cards = vec![card];
    app.clicks("open marketplace");
    app.lets_time_pass();
    app.clicks("search agent plugins");
    crate::items::built::is_on_its_way();
    app.cx.simulate_input("maps");
    app.cx.simulate_keystrokes("enter");
    app.clicks("settings page back");
    crate::items::built::arrives();
    app.lets_time_pass();
    app.clicks("open marketplace");
    app.lets_time_pass();
    assert!(app.sees("search agent plugins") && said.borrow().open.is_empty());
    app.clicks("search agent plugins");
    app.cx.simulate_keystrokes("enter");
    app.lets_time_pass();
    assert!(app.sees("agent plugin page"));
}

fn antigravity_has() -> AgentHas {
    in_phase(HarnessId::ANTIGRAVITY, AgentPhase::Ready)
}

/// Nothing comes over that would run by itself before the person said yes to it.
#[gpui::test]
fn claude_code_s_plugins_come_once_the_person_knows_what_they_run(cx: &mut TestAppContext) {
    let (mut app, said) = page(cx);
    app.agent_has(&said, antigravity_has());
    app.clicks("agent tab antigravity");
    app.lets_time_pass();
    let one = |name: &str, seen: &str| AgentBrings {
        name: name.into(),
        runs: (name != "Odd").then(|| "runs a script by itself when a chat starts".into()),
        seen: seen.into(),
    };
    let asks = |all: &[AgentBrings]| {
        let asks = all.to_vec();
        Some(Ok(AgentChanged {
            asks,
            ..AgentChanged::default()
        }))
    };
    let bring = |knows: &[AgentBrings]| AgentChange::BringOver {
        knows: knows.to_vec(),
    };
    let looking = "Looking inside Claude Code’s plugins…";
    let first = [one("Tidy", "1"), one("Odd", "2")];
    told();
    said.borrow_mut().to_change = asks(&first);
    app.picks_option("add your own", 2);
    assert_eq!(changes(&said), [bring(&[])]);
    assert!(app.sees("bring over") && app.sees("what they run"));
    assert_eq!(told(), [looking]);
    app.cx.simulate_keystrokes("escape");
    app.lets_time_pass();
    assert!(!app.sees("bring over") && changes(&said).is_empty());

    // Something else by the time of the yes: that is asked about.
    said.borrow_mut().to_change = asks(&first);
    app.picks_option("add your own", 2);
    let second = [one("Tidy", "3")];
    said.borrow_mut().to_change = asks(&second);
    app.clicks("say yes");
    app.lets_time_pass();
    assert_eq!(changes(&said), [bring(&[]), bring(&first)]);
    assert!(app.sees("bring over"));
    let came = AgentChanged {
        count: Some(2),
        ..AgentChanged::default()
    };
    said.borrow_mut().to_change = Some(Ok(came));
    told();
    app.clicks("say yes");
    app.lets_time_pass();
    assert_eq!(changes(&said), [bring(&second)]);
    assert_eq!(told(), [looking, "Brought over 2 plugins."]);
    assert!(!app.sees("bring over"));

    // Pressed twice, and another agent's page is open when the engine knows.
    crate::items::built::is_on_its_way();
    said.borrow_mut().to_change = asks(&first);
    app.picks_option("add your own", 2);
    app.picks_option("add your own", 2);
    assert_eq!(changes(&said), [bring(&[])]);
    app.clicks("agent tab claude");
    crate::items::built::arrives();
    app.lets_time_pass();
    app.clicks("agent tab antigravity");
    app.lets_time_pass();
    assert!(!app.sees("bring over"));
    assert_eq!(told(), [looking]);
}

/// npm says what a package is, and it is "Added" only when OpenCode has it.
#[gpui::test]
fn a_package_is_found_and_added(cx: &mut TestAppContext) {
    let (mut app, said) = page(cx);
    let mut has = in_phase(HarnessId::OPENCODE, AgentPhase::Ready);
    app.agent_has(&said, has.clone());
    app.clicks("agent tab opencode");
    app.clicks("open marketplace");
    app.lets_time_pass();
    assert!(app.sees("find package") && !app.sees("search agent plugins"));
    app.clicks("name on npm");
    app.cx.simulate_input("wakey");
    app.cx.simulate_keystrokes("enter");
    app.lets_time_pass();
    assert!(app.sees("package"));
    // The engine's word comes before what OpenCode has by then: the button waits for it.
    crate::items::built::is_on_its_way();
    app.clicks("add package");
    app.clicks("add package");
    let add = AgentChange::AddPackage {
        id: "wakey@1.0.0".into(),
    };
    assert_eq!(changes(&said), std::slice::from_ref(&add));
    has.plugins = vec![AgentPlugin {
        id: "wakey@1.0.0".into(),
        slug: "wakey".into(),
        is_on: true,
        ..Default::default()
    }];
    said.borrow_mut().has.insert(has.agent.clone(), has);
    crate::items::built::arrives();
    app.lets_time_pass();
    app.clicks("add package");
    assert!(changes(&said).is_empty());
    app.clicks("settings page back");
    app.lets_time_pass();
    assert!(app.sees("turn wakey"));
}

/// What isn't there any more leaves the keys to the next of its kind, and never to another kind.
#[gpui::test]
fn the_keys_stay_among_the_rows_of_a_kind(cx: &mut TestAppContext) {
    let (mut app, said) = page(cx);
    let mut has = claude_has();
    app.clicks("row server Files");
    has.servers.remove(0);
    app.agent_has(&said, has.clone());
    app.cx.simulate_keystrokes("backspace");
    app.lets_time_pass();
    assert!(
        app.sees("say yes") && !app.sees("act on Mail"),
        "Mail is asked about"
    );
    app.cx.simulate_keystrokes("escape");
    app.lets_time_pass();
    has.servers.clear();
    has.plugins.clear();
    app.agent_has(&said, has);
    app.cx.simulate_keystrokes("backspace");
    app.lets_time_pass();
    assert!(
        changes(&said).is_empty() && !app.sees("say yes"),
        "the skill stays"
    );
}

/// What is being typed stays when the engine has a question.
#[gpui::test]
fn a_question_doesn_t_take_a_form_away(cx: &mut TestAppContext) {
    let (mut app, said) = page(cx);
    app.agent_has(&said, antigravity_has());
    app.clicks("agent tab antigravity");
    app.lets_time_pass();
    let asks = vec![AgentBrings {
        name: "Tidy".into(),
        ..Default::default()
    }];
    said.borrow_mut().to_change = Some(Ok(AgentChanged {
        asks,
        ..Default::default()
    }));
    crate::items::built::is_on_its_way();
    app.picks_option("add your own", 2);
    crate::items::built::but_no_more();
    app.picks_option("add your own", 0);
    app.cx.simulate_input("no");
    crate::items::built::arrives();
    app.lets_time_pass();
    assert!(app.sees("bring over") && app.sees("form field 0"));
    app.cx.simulate_input("tes");
    app.clicks("say no");
    app.lets_time_pass();
    assert!(!app.sees("bring over"));
    changes(&said);
    app.clicks("send form");
    app.lets_time_pass();
    let add = AgentChange::AddServer {
        name: "notes".into(),
        target: String::new(),
    };
    assert_eq!(changes(&said), [add]);
}

/// The person comes to the beginning of the page, which is read again.
#[gpui::test]
fn the_page_at_the_side_leads_back(cx: &mut TestAppContext) {
    let (mut app, said) = page(cx);
    app.clicks("open marketplace");
    app.lets_time_pass();
    let count = said.borrow().looks.len();
    app.clicks("settings section Plugins & Skills");
    app.lets_time_pass();
    assert!(app.sees("turn Tidy"));
    let again = (agent(HarnessId::CLAUDE), AgentRead::Again);
    assert_eq!(said.borrow().looks[count..], [again]);
}
