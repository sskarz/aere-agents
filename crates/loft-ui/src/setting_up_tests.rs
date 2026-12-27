// Changed for Aere Agents: new here.
//! The first start, setting up an agent and connecting a machine, as the person goes through them. A stand-in answers for the engine.

use super::*;
use crate::settings::{Section, SettingsView};
use loft_protocol::{
    AgentAction, AgentSetup, AgentStep, DoorAsking, DoorConnecting, DoorDevice, DoorFound,
    DoorStatus, HarnessAuth, HarnessStatus, SecretString,
};
use std::cell::RefCell;
use std::rc::Rc;

/// What the engine was asked, and what it says of the agents.
#[derive(Default)]
struct Engine {
    asked: Vec<Request>,
    agents: HashMap<HarnessId, HarnessStatus>,
}

fn agent(id: &str) -> HarnessId {
    HarnessId(id.into())
}

fn status(installed: bool, signed_in: bool) -> HarnessStatus {
    HarnessStatus {
        installed,
        path: None,
        version: None,
        error: None,
        update: None,
        auth: installed.then_some(HarnessAuth {
            signed_in,
            account: None,
            login_command: None,
            hint: None,
            in_app: true,
        }),
        is_ours: installed,
        can_be_set_up: true,
    }
}

const ABSENT: (bool, bool) = (false, false);
const SIGNED_OUT: (bool, bool) = (true, false);
const READY: (bool, bool) = (true, true);
/// How the store knows what it follows.
const AGENTS: u64 = 1;
const PAGE: u64 = 2;
const ASKS: u64 = 3;

impl Shown<'_> {
    fn has_engine(&mut self) -> Rc<RefCell<Engine>> {
        let engine = Rc::new(RefCell::new(Engine::default()));
        let answers = engine.clone();
        // (What opens does so in the time of a real clock.)
        self.cx.update(|_, cx| cx.set_reduce_motion(true));
        self.store.update(self.cx, |store, _| {
            store.ws_ready = true;
            store.agent_setups.sub = Some(AGENTS);
            store.machines.unasked = Some(ASKS);
            store.stand_in = Some(Rc::new(move |body| {
                let mut engine = answers.borrow_mut();
                engine.asked.push(body.clone());
                match body {
                    Request::ProbeHarness { harness } => match engine.agents.get(harness) {
                        Some(status) => Ok(Response::HarnessStatus {
                            status: status.clone(),
                        }),
                        None => Err(ErrorBody::new(loft_protocol::ErrorCode::NotFound, "")),
                    },
                    _ => Ok(Response::Ok),
                }
            }));
        });
        engine
    }

    /// The engine looked at the usual agents and found them so.
    fn finds(&mut self, engine: &Rc<RefCell<Engine>>, found: [(&str, (bool, bool)); 3]) {
        for (id, (installed, signed_in)) in found {
            let status = status(installed, signed_in);
            engine.borrow_mut().agents.insert(agent(id), status);
        }
        (self.store).update(self.cx, |store, cx| store.probe_harnesses(cx));
        self.draws();
    }

    /// How far the engine is with Codex.
    fn is_at(&mut self, step: Option<AgentStep>) {
        let harness = agent(HarnessId::CODEX);
        let all = step.map(|step| AgentSetup { harness, step });
        (self.store).update(self.cx, |store, cx| {
            store.on_agent_setups(AGENTS, all.into_iter().collect(), cx)
        });
        self.draws();
    }

    fn sees(&mut self, what: &'static str) -> bool {
        self.cx.debug_bounds(what).is_some()
    }

    fn clicks(&mut self, what: &'static str) {
        let at = self.cx.debug_bounds(what).expect(what).center();
        self.cx.simulate_click(at, gpui::Modifiers::default());
        self.draws();
    }

    /// The window shows Settings instead, at this page.
    fn settings(&mut self, section: Section) -> Entity<SettingsView> {
        let store = self.store.clone();
        let view = self.cx.update(|window, cx| {
            let view = cx.new(|cx| {
                let mut view = SettingsView::new(store, window, cx);
                view.section = section;
                view
            });
            let shown = view.clone();
            window.replace_root(cx, |window, cx| {
                gpui_kit::component::Root::new(shown, window, cx)
            });
            view
        });
        self.draws();
        view
    }

    fn hears_of_machines(&mut self, sub: u64, status: DoorStatus) {
        (self.store).update(self.cx, |store, cx| store.on_machines(sub, status, cx));
        self.draws();
    }

    /// Settings ▸ Your machines, open.
    fn machines(&mut self, status: DoorStatus) -> Entity<SettingsView> {
        let view = self.settings(Section::Machines);
        (self.store).update(self.cx, |store, _| store.machines.page = Some(PAGE));
        self.hears_of_machines(PAGE, status);
        view
    }
}

/// What was asked of the engine since, but for looking at agents and the like.
fn asked(engine: &Rc<RefCell<Engine>>) -> Vec<Request> {
    let all = std::mem::take(&mut engine.borrow_mut().asked);
    let of_ours = |body: &Request| {
        matches!(
            body,
            Request::SetUpAgent { .. }
                | Request::CreateChat { .. }
                | Request::DoorShare { .. }
                | Request::DoorAnswer { .. }
                | Request::DoorRemove { .. }
                | Request::DoorConnect { .. }
                | Request::DoorConfirm { .. }
        )
    };
    all.into_iter().filter(of_ours).collect()
}

fn codex(action: AgentAction) -> Request {
    let harness = agent(HarnessId::CODEX);
    Request::SetUpAgent { harness, action }
}

fn new_app(cx: &mut TestAppContext) -> (Shown<'_>, Rc<RefCell<Engine>>) {
    let mut app = Shown::new(cx);
    let engine = app.has_engine();
    (app, engine)
}

const NONE: [(&str, (bool, bool)); 3] = [
    (HarnessId::CLAUDE, ABSENT),
    (HarnessId::CODEX, ABSENT),
    (HarnessId::OPENCODE, ABSENT),
];

#[gpui::test]
fn the_first_start_waits_for_an_agent_and_leads_to_a_chat(cx: &mut TestAppContext) {
    let (mut app, engine) = new_app(cx);
    app.finds(&engine, NONE);
    app.clicks("first-start");
    assert_eq!(asked(&engine), [], "there is nobody to talk to");

    let mut found = NONE;
    found[1].1 = SIGNED_OUT;
    app.finds(&engine, found);
    app.clicks("first-start");
    assert_eq!(asked(&engine), [], "Codex would answer nothing");

    found[1].1 = READY;
    app.finds(&engine, found);
    app.clicks("first-start");
    let begun = asked(&engine);
    assert!(
        matches!(&begun[..], [Request::CreateChat { .. }]),
        "{begun:?}"
    );
    let usual = (app.store).read_with(app.cx, |store, _| store.default_harness.clone());
    assert_eq!(usual, agent(HarnessId::CODEX));

    app.gets("chat", 3);
    app.opens("chat");
    assert!(!app.sees("first-start"));
}

#[gpui::test]
fn an_agent_that_was_set_up_is_signed_in_to_next(cx: &mut TestAppContext) {
    let (mut app, engine) = new_app(cx);
    app.finds(&engine, NONE);
    app.clicks("agent-set-up-codex");
    assert_eq!(asked(&engine), [codex(AgentAction::SetUp)]);
    app.is_at(Some(AgentStep::Downloading { done: 1, total: 2 }));
    assert!(!app.sees("agent-set-up-codex") && app.sees("agent-cancel-codex"));
    assert_eq!(asked(&engine), []);

    // It is there. The engine is asked how it stands with it, and then for its sign-in.
    engine
        .borrow_mut()
        .agents
        .insert(agent("codex"), status(true, false));
    app.is_at(None);
    let from_elsewhere = false;
    let sign_in = codex(AgentAction::SignIn { from_elsewhere });
    assert_eq!(asked(&engine), std::slice::from_ref(&sign_in));

    // Given up, it stays that way until the person wants it.
    let page = Some("https://example.com/".to_owned());
    app.is_at(Some(AgentStep::SigningIn {
        page,
        code: None,
        takes_code: false,
    }));
    app.clicks("agent-cancel-codex");
    app.is_at(None);
    assert_eq!(asked(&engine), [codex(AgentAction::Cancel)]);
    app.clicks("agent-sign-in-codex");
    assert_eq!(asked(&engine), [sign_in]);
}

#[gpui::test]
fn a_download_that_is_given_up_leads_to_no_sign_in(cx: &mut TestAppContext) {
    let (mut app, engine) = new_app(cx);
    app.finds(&engine, NONE);
    app.clicks("agent-set-up-codex");
    app.is_at(Some(AgentStep::Unpacking));
    app.clicks("agent-cancel-codex");
    // (It was there a moment before.)
    engine
        .borrow_mut()
        .agents
        .insert(agent("codex"), status(true, false));
    app.is_at(None);
    let all = [codex(AgentAction::SetUp), codex(AgentAction::Cancel)];
    assert_eq!(asked(&engine), all);
}

#[gpui::test]
fn the_code_from_the_page_goes_to_the_agent_and_nowhere_else(cx: &mut TestAppContext) {
    let (mut app, engine) = new_app(cx);
    let mut found = NONE;
    found[1].1 = SIGNED_OUT;
    app.finds(&engine, found);
    app.is_at(Some(AgentStep::SigningIn {
        page: Some("https://example.com/".into()),
        code: None,
        takes_code: true,
    }));
    assert!(!app.sees("agent-code-codex"), "most need none");
    app.clicks("agent-page-codex");
    assert_eq!(app.cx.opened_url().as_deref(), Some("https://example.com/"));
    // (The field has the keys.)
    app.cx.simulate_input(" abc#def ");
    app.clicks("agent-code-codex");
    let code = SecretString::new("abc#def");
    assert_eq!(asked(&engine), [codex(AgentAction::Code { code })]);
    app.clicks("agent-code-codex");
    assert_eq!(asked(&engine), [], "it isn't kept");
}

fn door() -> DoorStatus {
    DoorStatus {
        is_sharing: true,
        is_looking: true,
        found: vec![DoorFound {
            sign: Some("mark".into()),
            name: "Laptop".into(),
            kind: "macBook".into(),
        }],
        ..DoorStatus::default()
    }
}

fn asking(code: &str) -> Option<DoorAsking> {
    Some(DoorAsking {
        name: "Laptop".into(),
        is_phone: false,
        code: code.into(),
        unasked_from: None,
        is_over_ssh: false,
    })
}

#[gpui::test]
fn a_machine_that_asks_gets_no_yes_by_accident(cx: &mut TestAppContext) {
    let (mut app, engine) = new_app(cx);
    app.machines(door());
    let ask = |code: &str| DoorStatus {
        asking: asking(code),
        ..door()
    };
    app.hears_of_machines(PAGE, ask("123 456"));
    app.clicks("machine-yes");
    assert_eq!(asked(&engine), [], "it only just came");
    app.waits(800);
    // Another one, in the same place.
    app.hears_of_machines(PAGE, ask("654 321"));
    app.clicks("machine-yes");
    assert_eq!(asked(&engine), []);
    app.waits(800);
    app.clicks("machine-yes");
    let (allow, code) = (true, "654 321".to_owned());
    assert_eq!(asked(&engine), [Request::DoorAnswer { allow, code }]);
}

#[gpui::test]
fn a_machine_is_connected_once_both_showed_the_same(cx: &mut TestAppContext) {
    let (mut app, engine) = new_app(cx);
    app.machines(door());
    app.clicks("machine-connect-0");
    let to = "mark".to_owned();
    assert_eq!(asked(&engine), [Request::DoorConnect { to }]);
    let at = |code: Option<&str>, has_said_yes| DoorStatus {
        connecting: Some(DoorConnecting {
            name: "Laptop".into(),
            kind: "macBook".into(),
            code: code.map(Into::into),
            has_said_yes,
            problem: None,
        }),
        ..door()
    };
    app.hears_of_machines(PAGE, at(None, false));
    app.clicks("machine-connect-0");
    assert_eq!(asked(&engine), [], "one at a time");
    assert!(!app.sees("machine-yes"));
    app.hears_of_machines(PAGE, at(Some("123 456"), false));
    app.waits(800);
    app.clicks("machine-yes");
    let (allow, code) = (true, "123 456".to_owned());
    assert_eq!(asked(&engine), [Request::DoorConfirm { allow, code }]);
    app.hears_of_machines(PAGE, at(Some("123 456"), true));
    assert!(!app.sees("machine-yes") && app.sees("machine-no"));
}

#[gpui::test]
fn who_comes_in_along_with_a_yes_is_named_before_it(cx: &mut TestAppContext) {
    let (mut app, _engine) = new_app(cx);
    let phone = DoorDevice {
        id: "phone".into(),
        name: "Phone".into(),
        is_phone: true,
        allowed_at: 0,
        last_seen: 0,
        is_here: false,
        machine: None,
    };
    let status = |is_sharing| DoorStatus {
        is_sharing,
        asking: asking("123 456"),
        devices: vec![phone.clone()],
        ..door()
    };
    app.machines(status(false));
    assert!(app.sees("Can come in again then: Phone"));
    app.hears_of_machines(PAGE, status(true));
    assert!(!app.sees("Can come in again then: Phone"));
}

#[gpui::test]
fn the_page_is_followed_only_while_it_is_shown(cx: &mut TestAppContext) {
    let (mut app, _engine) = new_app(cx);
    let view = app.machines(door());
    let is_open = |app: &Shown| {
        (app.store).read_with(app.cx, |store, _| {
            store.machines.is_open || store.machines.page.is_some()
        })
    };
    assert!(is_open(&app));
    view.update(app.cx, |view, cx| {
        view.section = Section::Appearance;
        cx.notify();
    });
    app.draws();
    assert!(!is_open(&app));

    // Nor once the window is closed.
    view.update(app.cx, |view, cx| {
        view.section = Section::Machines;
        cx.notify();
    });
    app.draws();
    assert!(is_open(&app));
    drop(view);
    let store = app.store.clone();
    app.cx.update(|window, cx| {
        window.replace_root(cx, |window, cx| {
            let workspace = cx.new(|cx| WorkspaceView::new(store, window, cx));
            gpui_kit::component::Root::new(workspace, window, cx)
        });
    });
    app.draws();
    assert!(!is_open(&app));
}

#[gpui::test]
fn one_that_asks_is_announced_once_and_not_on_its_page(cx: &mut TestAppContext) {
    let (mut app, _engine) = new_app(cx);
    let told = Rc::new(RefCell::new(0));
    let counts = told.clone();
    let _heard = app.cx.update(|_, cx| {
        cx.subscribe(&app.store, move |_, event, _| {
            if matches!(event, StoreEvent::MachineAsks) {
                *counts.borrow_mut() += 1;
            }
        })
    });
    let asks = |code| DoorStatus {
        asking: asking(code),
        ..DoorStatus::default()
    };
    app.hears_of_machines(ASKS, asks("123 456"));
    app.hears_of_machines(ASKS, asks("123 456"));
    assert_eq!(*told.borrow(), 1);
    app.hears_of_machines(ASKS, DoorStatus::default());
    assert_eq!(*told.borrow(), 1);
    app.machines(door());
    app.hears_of_machines(ASKS, asks("654 321"));
    assert_eq!(*told.borrow(), 1);
}
