// Changed for Aere Agents: new here.
//! A project's own tools: as pictures in the Context tab, in the settings, and the card that adds or changes one.

use super::given_tests::{given, skill};
use super::*;
use crate::settings::project_card::Page;
use crate::store::StoreEvent;
use loft_protocol::{ContextChange, ProjectTool, SecretString, ToolDraft, ToolSignIn};

pub(super) fn tool(name: &str) -> ProjectTool {
    ProjectTool {
        id: name.to_lowercase(),
        name: name.into(),
        target: "npx some-server".into(),
        is_web: false,
        plugin: None,
        key_names: Vec::new(),
        is_on: true,
        tool_count: Some(2),
        problem: None,
        sign_in: ToolSignIn::default(),
        moved_from: Vec::new(),
    }
}

fn with_tools(tools: Vec<ProjectTool>) -> Kept {
    let mut kept = given("", &[], &[]);
    kept.context.tools = tools;
    kept
}

fn wants_sign_in() -> ProjectTool {
    ProjectTool {
        target: "https://example.com/mcp".into(),
        is_web: true,
        sign_in: ToolSignIn {
            is_wanted: true,
            ..ToolSignIn::default()
        },
        ..tool("Discord")
    }
}

impl Kept {
    pub(super) fn changes_tools(&mut self, change: &ContextChange) {
        let has = &mut self.context.tools;
        match change {
            ContextChange::SaveTool { draft } => {
                let new = ProjectTool {
                    id: draft.id.clone(),
                    target: draft.target.clone(),
                    key_names: draft.keys.iter().map(|key| key.name.clone()).collect(),
                    ..tool(&draft.name)
                };
                match has.iter_mut().find(|tool| tool.id == draft.id) {
                    Some(old) => *old = new,
                    None => has.push(new),
                }
            }
            ContextChange::TurnTool { id, is_on } => {
                has.iter_mut().find(|tool| tool.id == *id).unwrap().is_on = *is_on;
            }
            ContextChange::RemoveTool { id } => {
                self.tools_gone
                    .extend(has.extract_if(.., |tool| tool.id == *id));
            }
            ContextChange::RestoreTool { id } => {
                has.extend(self.tools_gone.extract_if(.., |tool| tool.id == *id));
            }
            ContextChange::SignOutOfTool { id } => {
                let tool = has.iter_mut().find(|tool| tool.id == *id);
                tool.unwrap().sign_in = ToolSignIn::default();
            }
            _ => unreachable!(),
        }
    }
}

impl Shown<'_> {
    /// By the menu of the Context tab.
    fn adds_a_tool(&mut self) {
        self.clicks("add context");
        self.cx.simulate_keystrokes("down down down down enter");
        self.settles();
        self.clicks("set up a tool");
        self.settles();
        assert!(self.sees("save tool"));
    }

    pub(super) fn clicks_right(&mut self, what: &'static str) {
        let at = self.hovers(what);
        let (right, plain) = (gpui::MouseButton::Right, gpui::Modifiers::default());
        self.cx.simulate_mouse_down(at, right, plain);
        self.cx.simulate_mouse_up(at, right, plain);
        self.draws();
    }

    fn has_typed_a_tool(&mut self) {
        self.types("Discord");
        self.cx.simulate_keystrokes("tab");
        self.types("npx some-server");
    }
}

/// What the engine was asked since it was asked last, but what is only looked at.
fn drafts(engine: &Engine) -> (Vec<ToolDraft>, Vec<ToolDraft>) {
    let (mut tried, mut saved) = (Vec::new(), Vec::new());
    for request in std::mem::take(&mut engine.borrow_mut().asked) {
        match request {
            Request::CheckToolDraft { draft, .. } => tried.push(draft),
            Request::ChangeProjectContext {
                change: ContextChange::SaveTool { draft },
                ..
            } => saved.push(draft),
            _ => {}
        }
    }
    (tried, saved)
}

#[gpui::test]
fn tools_stand_before_skills_and_have_a_filter(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let mut kept = with_tools(vec![tool("Discord")]);
    kept.context.skills.push(skill("Letters"));
    app.has_made(kept);
    app.clicks("tab Context");
    let left = |app: &mut Shown, name| app.cx.debug_bounds(name).unwrap().left();
    assert!(left(&mut app, "tool Discord") < left(&mut app, "skill Letters"));
    app.clicks("filter context");
    app.cx.simulate_keystrokes("down down enter");
    app.draws();
    assert!(app.sees("tool Discord") && !app.sees("skill Letters"));
}

/// It is tried once, and that very draft is what is saved.
#[gpui::test]
fn a_tool_is_tried_and_added_with_one_press(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(with_tools(Vec::new()));
    app.clicks("tab Context");
    app.adds_a_tool();
    app.has_typed_a_tool();
    app.clicks("add key");
    app.types("TOKEN");
    app.cx.simulate_keystrokes("tab");
    app.types("abc");
    asked(&engine);
    app.clicks("save tool");
    app.draws();
    let (tried, saved) = drafts(&engine);
    assert_eq!(tried, saved);
    let [draft] = &saved[..] else {
        panic!("{saved:?}");
    };
    assert_eq!(
        (&*draft.name, &*draft.target),
        ("Discord", "npx some-server")
    );
    assert_eq!(draft.keys[0].name, "TOKEN");
    assert_eq!(draft.keys[0].value, Some(SecretString::new("abc")));
    app.is_given();
    app.settles();
    assert!(app.sees("tool Discord") && !app.sees("save tool"));
}

#[gpui::test]
fn one_that_doesnt_work_needs_a_second_press(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let mut kept = with_tools(Vec::new());
    kept.found.problem = Some("It stopped right after it started.".into());
    let engine = app.has_made(kept);
    app.clicks("tab Context");
    app.adds_a_tool();
    app.has_typed_a_tool();
    app.clicks("save tool");
    app.draws();
    assert!(app.sees("tool status") && app.sees("save tool"));
    let (tried, saved) = drafts(&engine);
    assert_eq!((tried.len(), saved.len()), (1, 0));
    // Another command is another tool: it is tried again.
    app.types(" now");
    app.clicks("save tool");
    app.draws();
    let (tried, saved) = drafts(&engine);
    assert_eq!((tried.len(), saved.len()), (1, 0));
    app.clicks("save tool");
    app.settles();
    let (tried, saved) = drafts(&engine);
    assert_eq!((tried.len(), saved.len()), (0, 1));
    assert!(!app.sees("save tool"));
}

#[gpui::test]
fn what_is_missing_is_said_and_nothing_is_added(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(with_tools(Vec::new()));
    app.clicks("tab Context");
    app.adds_a_tool();
    for _ in 0..2 {
        app.clicks("save tool");
        app.draws();
        assert!(app.sees("tool status"));
    }
    assert!(drafts(&engine).1.is_empty());
    app.clicks("cancel tool");
    app.settles();
    assert!(!app.sees("save tool"));
}

/// Its value never comes here: it stays by its name, and goes with it.
#[gpui::test]
fn a_saved_key_stays_unless_it_is_typed_again(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let has_key = ProjectTool {
        key_names: vec!["TOKEN".into()],
        ..tool("Discord")
    };
    let engine = app.has_made(with_tools(vec![has_key]));
    app.clicks("tab Context");
    app.clicks("tool Discord");
    app.draws();
    app.types(" two");
    app.clicks("save tool");
    app.draws();
    let (_, saved) = drafts(&engine);
    assert_eq!(saved[0].id, "discord");
    assert_eq!(
        (&*saved[0].keys[0].name, &saved[0].keys[0].value),
        ("TOKEN", &None)
    );
}

#[gpui::test]
fn a_card_that_goes_stops_what_it_tries(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(with_tools(Vec::new()));
    app.clicks("tab Context");
    app.adds_a_tool();
    app.has_typed_a_tool();
    built::is_on_its_way();
    app.clicks("check tool");
    app.clicks("cancel tool");
    app.settles();
    let asked = asked(&engine);
    let is_stopped = |request: &Request| matches!(request, Request::StopToolCheck { .. });
    assert!(asked.iter().any(is_stopped), "{asked:?}");
}

/// It is saved while the card goes: what is behind it stays.
#[gpui::test]
fn an_edited_tool_s_card_closes_once(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let tool = wants_sign_in();
    app.has_made(with_tools(vec![tool.clone()]));
    app.cx.update(|_, cx| cx.set_reduce_motion(false));
    app.sets_up(Page::Tools);
    let store = app.store.clone();
    app.cx.update(|window, cx| {
        crate::project::tools::open_card(&store, &ProjectId("p".into()), Some(&tool), window, cx);
    });
    app.settles();
    app.clicks("check tool");
    app.settles();
    built::is_on_its_way();
    app.clicks("save tool");
    app.clicks("cancel tool");
    app.draws();
    built::arrives();
    app.draws();
    app.settles();
    assert!(!app.sees("save tool") && app.sees("sign in Discord"));
}

#[gpui::test]
fn a_sign_in_opens_its_page_and_is_waited_for(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(with_tools(vec![wants_sign_in()]));
    app.sets_up(Page::Tools);
    app.clicks("sign in Discord");
    app.draws();
    let asked = super::asked(&engine);
    let is_waited_for = |request: &Request| matches!(request, Request::FinishToolSignIn { .. });
    assert!(asked.iter().any(is_waited_for), "{asked:?}");
    let opened = app.cx.opened_url().unwrap();
    // On Linux every account can read what a program is started with.
    assert_eq!(opened.contains("state=1"), !cfg!(target_os = "linux"));
    engine.borrow_mut().context.tools[0].sign_in.is_waiting = true;
    app.is_given();
    app.clicks("sign in Discord");
    let asked = super::asked(&engine);
    assert!(
        matches!(asked[..], [Request::StopToolSignIn { .. }]),
        "{asked:?}"
    );
}

#[gpui::test]
fn a_check_that_was_stopped_is_no_error(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(with_tools(vec![tool("Discord")]));
    app.clicks("tab Context");
    let said = Rc::new(RefCell::new(Vec::new()));
    let hears = said.clone();
    let _heard = app.cx.update(|_, cx| {
        cx.subscribe(&app.store, move |_, event, _| {
            if let StoreEvent::Notify { message, .. } = event {
                hears.borrow_mut().push(message.clone());
            }
        })
    });
    engine.borrow_mut().stops_checks = true;
    app.clicks_right("tool Discord");
    app.cx.simulate_keystrokes("down down enter");
    app.draws();
    assert_eq!(*said.borrow(), ["Checking Discord…"]);
}

#[gpui::test]
fn a_tool_is_turned_off_and_had_back(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(with_tools(vec![tool("Discord"), tool("Maps")]));
    app.sets_up(Page::Tools);
    app.clicks("turn Discord");
    assert!(!engine.borrow().context.tools[0].is_on);
    app.clicks("options Discord");
    app.cx.simulate_keystrokes("up enter");
    app.draws();
    assert_eq!(engine.borrow().context.tools.len(), 1);
    assert!(app.sees("options Maps") && !app.sees("options Discord"));
    app.clicks("undo removal");
    assert_eq!(engine.borrow().context.tools.len(), 2);
    assert!(app.sees("options Discord"));
}

/// What a project that was put away has can be seen and taken out, not changed.
#[gpui::test]
fn an_archived_projects_tool_stays_as_it_is(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(with_tools(vec![tool("Discord")]));
    app.becomes(|projects| projects[0].is_archived = true);
    app.clicks("tab Context");
    app.clicks("tool Discord");
    app.settles();
    assert!(!app.sees("save tool") && !app.is_set_up());
    app.clicks_right("tool Discord");
    app.cx.simulate_keystrokes("down enter");
    app.draws();
    assert!(engine.borrow().context.tools.is_empty());
}

/// From its picture, in the Context tab.
#[gpui::test]
fn a_tool_that_was_taken_out_there_can_be_had_back(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(with_tools(vec![tool("Discord")]));
    app.clicks("tab Context");
    app.clicks_right("tool Discord");
    app.cx.simulate_keystrokes("up enter");
    app.draws();
    assert!(engine.borrow().context.tools.is_empty());
    app.clicks("undo folder");
    app.draws();
    assert!(app.sees("tool Discord") && !app.sees("undo folder"));
}

/// A press beside the card isn't a wish to lose what was typed, and a key's line that goes leaves the keys to the card.
#[gpui::test]
fn what_was_typed_of_a_tool_stays(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(with_tools(Vec::new()));
    app.clicks("tab Context");
    app.adds_a_tool();
    app.has_typed_a_tool();
    let beside = gpui::point(gpui::px(4.), gpui::px(300.));
    app.cx.simulate_click(beside, gpui::Modifiers::default());
    app.settles();
    assert!(app.sees("save tool"));
    app.clicks("add key");
    app.clicks("remove key");
    app.types(" two");
    app.cx.simulate_keystrokes("enter");
    app.draws();
    assert_eq!(drafts(&engine).1[0].name, "Discord two");
}
