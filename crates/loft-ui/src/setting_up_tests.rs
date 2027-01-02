// Changed for Aere Agents: new here.
//! The first start, setting up an agent and connecting a machine, as the person goes through them. A stand-in answers for the engine.

use super::*;
use crate::settings::{Section, SettingsView};
use loft_protocol::{
    AgentAction, AgentSetup, AgentStep, DoorAsking, DoorConnecting, DoorDevice, DoorFound,
    DoorStatus, HarnessAuth, HarnessStatus, Machine, MachineAct, SecretString, UpdateCheck,
};
use std::cell::RefCell;
use std::rc::Rc;

/// What the engine was asked, and what it says of the agents.
#[derive(Default)]
struct Engine {
    asked: Vec<Request>,
    agents: HashMap<HarnessId, HarnessStatus>,
    /// Earlier chats returned for `Request::EarlierChats` during onboarding folder discovery.
    earlier: HashMap<HarnessId, Vec<loft_protocol::EarlierChat>>,
    /// Optional error returned by `Request::CreateChat`.
    create_chat_err: Option<&'static str>,
    /// Optional thread returned by `Request::CreateChat` (otherwise `Response::Ok`).
    create_chat_thread: Option<loft_protocol::Thread>,
    /// Why it does nothing with an agent.
    refuses: Option<&'static str>,
    /// Where agents may work.
    work: loft_protocol::MachineWork,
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
                    Request::SetUpAgent { .. } if let Some(why) = engine.refuses => {
                        Err(ErrorBody::new(loft_protocol::ErrorCode::Conflict, why))
                    }
                    Request::MachineWork => {
                        let work = engine.work.clone();
                        Ok(Response::MachineWork { work })
                    }
                    Request::SetMachineWork { machine, may } => {
                        let work = &mut engine.work;
                        match machine {
                            None => work.here = Some(*may),
                            Some(id) => {
                                let one = work.machines.iter_mut().find(|one| one.id == *id);
                                one.expect("a machine").may = *may;
                            }
                        }
                        let work = work.clone();
                        Ok(Response::MachineWork { work })
                    }
                    Request::CreateChat { .. } => {
                        if let Some(why) = engine.create_chat_err {
                            Err(ErrorBody::new(loft_protocol::ErrorCode::BadRequest, why))
                        } else if let Some(thread) = engine.create_chat_thread.clone() {
                            Ok(Response::Thread { thread })
                        } else {
                            Ok(Response::Ok)
                        }
                    }
                    Request::UpdateStatus => Ok(Response::UpdateCheck {
                        check: UpdateCheck::NotChecked,
                    }),
                    Request::CheckForUpdates { .. } => Ok(Response::UpdateCheck {
                        check: UpdateCheck::UpToDate {
                            version: env!("CARGO_PKG_VERSION").to_owned(),
                            as_of: "2027-01-01".into(),
                        },
                    }),
                    Request::EarlierChats { harness, .. } => {
                        let chats = engine.earlier.get(harness).cloned().unwrap_or_default();
                        let page = loft_protocol::EarlierPage {
                            chats,
                            next: None,
                            deletes_copies: false,
                        };
                        Ok(Response::EarlierChats { page })
                    }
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

    /// The window shows Settings instead, at this page.
    pub(super) fn settings(&mut self, section: Section) -> Entity<SettingsView> {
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
                | Request::DoorConnectSsh { .. }
                | Request::DoorConfirm { .. }
                | Request::DoorGrant { .. }
                | Request::DoorWish { .. }
                | Request::DoorScreenGrant { .. }
                | Request::DoorScreenWish { .. }
                | Request::DoorStopScreen { .. }
                | Request::SetMachineWork { .. }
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
    assert!(app.sees("first-start-begin"));
    app.clicks("first-start-begin");
    app.clicks("first-start-continue");
    assert!(!app.sees("first-start"), "there is nobody to talk to");
    assert_eq!(asked(&engine), []);

    let mut found = NONE;
    found[1].1 = SIGNED_OUT;
    app.finds(&engine, found);
    app.clicks("first-start-continue");
    assert!(!app.sees("first-start"), "Codex would answer nothing");
    assert_eq!(asked(&engine), []);

    found[1].1 = READY;
    app.finds(&engine, found);
    app.clicks("first-start-continue");
    assert!(app.sees("first-start"));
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
    assert!(!app.sees("first-start-stage"));
}

/// Which agent a "Set up" is of, and how it stands with it (never Copilot).
#[gpui::test]
fn a_reader_hears_each_agent_at_the_first_start(cx: &mut TestAppContext) {
    let mut app = Shown::listening(cx);
    let engine = app.has_engine();
    let mut found = NONE;
    found[1].1 = READY;
    app.finds(&engine, found);
    assert!(app.tree().has("Begin"));
    app.reader_presses("Begin");
    let said = app.tree().of(gpui_kit::accesskit::Role::Group);
    // (A Mac says "Mac".)
    let missing = match crate::host::is_mac() {
        true => "Claude Code: Not on this Mac yet",
        false => "Claude Code: Not on this computer yet",
    };
    for words in [
        missing,
        "Codex: ✓ Ready · your ChatGPT sign-in",
        "Antigravity: Not installed",
    ] {
        assert!(said.iter().any(|it| it == words), "{words}: {said:#?}");
    }
    assert!(
        !said.iter().any(|it| it.contains("Copilot")),
        "Copilot never appears in onboarding: {said:#?}"
    );
}

/// Who pays with a key, and has no account, comes past it too.
#[gpui::test]
fn the_first_start_takes_a_key_as_well(cx: &mut TestAppContext) {
    let (mut app, engine) = new_app(cx);
    let mut found = NONE;
    found[0].1 = SIGNED_OUT;
    app.finds(&engine, found);
    app.clicks("first-start-begin");
    assert!(app.sees("agent-own-key-claude") && !app.sees("agent-own-key-codex"));
    app.clicks("agent-own-key-claude");
    app.waits(400);
    app.cx.simulate_input("sk-ant-made-up");
    let others = app
        .store
        .update(app.cx, |store, _| store.stand_in.take().unwrap());
    app.store.update(app.cx, |store, _| {
        store.stand_in = Some(Rc::new(move |body| match body {
            Request::ChangeKeys { .. } => {
                let keys = Default::default();
                let answer = loft_protocol::KeyAnswer::Done { keys };
                Ok(Response::KeysChanged { answer })
            }
            _ => others(body),
        }));
    });
    let ready = status(true, true);
    (engine.borrow_mut().agents).insert(agent(HarnessId::CLAUDE), ready);
    app.cx.simulate_keystrokes("enter");
    app.draws();
    assert!(!app.sees("keys-card") && !app.sees("agent-own-key-claude"));
    asked(&engine);
    app.clicks("first-start-continue");
    app.clicks("first-start");
    let begun = asked(&engine);
    let is_chat = matches!(&begun[..], [Request::CreateChat { .. }]);
    assert!(is_chat, "{begun:?}");
}

/// It is for somebody who has no chat yet, or no agent. Everybody else gets
/// what they had.
#[gpui::test]
fn the_first_start_comes_to_nobody_who_is_past_it(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.draws();
    assert!(
        !app.sees("first-start-stage"),
        "which chats there are isn't known"
    );
    let engine = app.has_engine();
    let conn = |app: &mut Shown, conn| {
        app.store.update(app.cx, |store, _| store.conn = conn);
        app.draws();
    };
    conn(&mut app, ConnState::Connecting);
    assert!(!app.sees("first-start-stage"), "nor without the engine");
    conn(&mut app, ConnState::Connected);
    assert!(app.sees("first-start-stage"));

    // The first chat is there, and then none is open.
    let closes = |app: &mut Shown| {
        app.store.update(app.cx, |store, cx| {
            store.selected = None;
            cx.notify();
        });
        app.draws();
    };
    let mut found = NONE;
    found[1].1 = READY;
    app.finds(&engine, found);
    app.gets("chat", 3);
    app.opens("chat");
    closes(&mut app);
    assert!(!app.sees("first-start-stage"));

    // Nor when that chat is deleted: the project made for it stays.
    app.store.update(app.cx, |store, _| {
        store.workspace.threads.clear();
        store.workspace.projects.push(some_project());
    });
    closes(&mut app);
    assert!(!app.sees("first-start-stage"));
}

fn some_project() -> loft_protocol::Project {
    loft_protocol::Project {
        id: ProjectId("chats".into()),
        name: "Chats".into(),
        root_path: "/nowhere".into(),
        created_at_ms: 0,
        defaults: Default::default(),
        icon: None,
        is_muted: false,
        folders: Vec::new(),
        stamp: Default::default(),
        is_archived: false,
    }
}

/// Somebody with chats whose agents are gone has nobody to talk to either.
#[gpui::test]
fn the_first_start_comes_again_once_no_agent_is_left(cx: &mut TestAppContext) {
    let (mut app, engine) = new_app(cx);
    app.gets("chat", 3);
    app.opens("chat");
    let nobody_open = |app: &mut Shown| {
        app.store.update(app.cx, |store, _| store.selected = None);
        app.draws();
    };
    nobody_open(&mut app);
    assert!(!app.sees("first-start-stage"), "nobody has looked yet");
    // (All that Aere knows, not only the three.)
    for (id, _) in crate::settings::agents() {
        let absent = status(false, false);
        engine.borrow_mut().agents.insert(agent(id), absent);
    }
    app.finds(&engine, NONE);
    nobody_open(&mut app);
    assert!(app.sees("first-start-stage"));
}

#[gpui::test]
fn the_first_chat_is_with_the_usual_agent_if_it_can_answer(cx: &mut TestAppContext) {
    let (mut app, engine) = new_app(cx);
    let usual = |app: &mut Shown| {
        app.clicks("first-start");
        let begun = asked(&engine);
        let [Request::CreateChat { harness, .. }] = &begun[..] else {
            panic!("{begun:?}");
        };
        harness.clone()
    };
    // OpenCode has models that ask for no sign-in.
    let mut found = NONE;
    found[2].1 = SIGNED_OUT;
    app.finds(&engine, found);
    app.clicks("first-start-begin");
    app.clicks("first-start-continue");
    assert_eq!(usual(&mut app), agent(HarnessId::OPENCODE));
    (found[0].1, found[1].1, found[2].1) = (READY, READY, READY);
    app.finds(&engine, found);
    for (id, _) in found {
        (app.store).update(app.cx, |store, _| store.default_harness = agent(id));
        assert_eq!(usual(&mut app), agent(id));
    }
}

/// Direction C 4-step Cue onboarding: Hello -> Agents -> recent agent folders + Skip -> Launch.
#[gpui::test]
fn cue_onboarding_four_steps_recent_folders_and_skip(cx: &mut TestAppContext) {
    let (mut app, engine) = new_app(cx);
    let earlier = |path: &str, own_folder: bool, updated_at_ms: i64| loft_protocol::EarlierChat {
        id: path.into(),
        folder: Some(path.into()),
        own_folder,
        updated_at_ms: Some(updated_at_ms),
        ..Default::default()
    };
    {
        let mut eng = engine.borrow_mut();
        eng.earlier.insert(
            agent(HarnessId::CLAUDE),
            vec![
                earlier("/tmp/aere-scratch", true, 900),
                earlier("/tmp/code/my-app", false, 500),
            ],
        );
        eng.earlier.insert(
            agent(HarnessId::CODEX),
            vec![earlier("/tmp/code/website", false, 400)],
        );
    }
    let found = [
        (HarnessId::CLAUDE, READY),
        (HarnessId::CODEX, READY),
        (HarnessId::OPENCODE, ABSENT),
    ];
    app.finds(&engine, found);

    // Step 1: Hello
    assert!(app.sees("first-start-begin"));
    app.clicks("first-start-begin");

    // Step 2: Your agents (pick Claude Code ring)
    assert!(app.sees("first-start-ring-claude") && app.sees("first-start-ring-codex"));
    app.clicks("first-start-ring-claude");
    app.clicks("first-start-continue");
    app.draws();

    // Step 3: Your folder (only non-scratch recent agent folders + Choose… + Skip)
    assert!(app.sees("first-start-folder-0") && app.sees("first-start-folder-1"));
    assert!(!app.sees("first-start-folder-2"));
    assert!(app.sees("first-start-choose-folder") && app.sees("first-start-skip"));

    // Select second recent folder (`website`) and start.
    app.clicks("first-start-folder-1");
    asked(&engine);
    app.clicks("first-start");
    let begun = asked(&engine);
    assert_eq!(
        begun,
        [Request::CreateChat {
            harness: agent(HarnessId::CLAUDE),
            folder: Some("/tmp/code/website".into()),
            own_copy: false,
        }]
    );

    // Skip clears folder and launches with None.
    app.clicks("first-start-skip");
    let skipped = asked(&engine);
    assert_eq!(
        skipped,
        [Request::CreateChat {
            harness: agent(HarnessId::CLAUDE),
            folder: None,
            own_copy: false,
        }]
    );
}

/// Clicking `Choose…` on Step 3 opens Aere's inline FolderPicker and passes the picked folder to launch.
#[gpui::test]
fn cue_onboarding_choose_opens_inline_folder_picker(cx: &mut TestAppContext) {
    let mut app = Shown::listening(cx);
    let engine = app.has_engine();
    let mut found = NONE;
    found[0].1 = READY;
    app.finds(&engine, found);

    app.reader_presses("Begin");
    app.reader_presses("Continue");
    assert!(app.tree().has("Choose folder"));
    app.reader_presses("Choose folder");

    let tree = app.tree();
    assert!(tree.has("Use this folder") && tree.has("The folder above"));
    asked(&engine);
    app.reader_presses("Use this folder");
    app.reader_presses("Start");
    let begun = asked(&engine);
    assert!(
        matches!(
            &begun[..],
            [Request::CreateChat {
                folder: Some(_),
                ..
            }]
        ),
        "{begun:?}"
    );
}

/// Full motion plays Step 4's brief Cue launch beat before creating the chat.
#[gpui::test]
fn cue_onboarding_full_motion_plays_launch_beat(cx: &mut TestAppContext) {
    let (mut app, engine) = new_app(cx);
    let mut found = NONE;
    found[0].1 = READY;
    app.finds(&engine, found);

    app.cx.update(|window, cx| {
        window.activate_window();
        cx.set_reduce_motion(false);
    });
    app.waits(500);
    app.clicks("first-start-begin");
    app.waits(500);
    app.clicks("first-start-continue");
    app.waits(500);
    asked(&engine);
    app.clicks("first-start");
    assert!(app.sees("first-start-launch"));
    assert_eq!(asked(&engine), [], "brief launch beat runs first");
    app.waits(500);
    let begun = asked(&engine);
    assert!(
        matches!(&begun[..], [Request::CreateChat { .. }]),
        "{begun:?}"
    );
    assert_eq!(
        crate::first_start::pending_tasks(),
        0,
        "no residual onboarding timers after launch"
    );
}

/// Reduce Motion launches immediately with zero animation delay or idle timers.
#[gpui::test]
fn cue_onboarding_reduce_motion_launches_immediately(cx: &mut TestAppContext) {
    let (mut app, engine) = new_app(cx);
    let mut found = NONE;
    found[0].1 = READY;
    app.finds(&engine, found);

    app.clicks("first-start-begin");
    assert_eq!(
        crate::first_start::pending_tasks(),
        0,
        "no spotlight timer under Reduce Motion"
    );
    app.clicks("first-start-continue");
    asked(&engine);
    app.clicks("first-start");
    let immediate = asked(&engine);
    assert!(
        matches!(&immediate[..], [Request::CreateChat { .. }]),
        "{immediate:?}"
    );
    assert_eq!(
        crate::first_start::pending_tasks(),
        0,
        "no launch timer under Reduce Motion"
    );
}

/// Failed launch returns from Step 4 to Step 3 with an error so the user can retry.
#[gpui::test]
fn cue_onboarding_failed_launch_returns_to_folder_for_retry(cx: &mut TestAppContext) {
    let (mut app, engine) = new_app(cx);
    let mut found = NONE;
    found[0].1 = READY;
    app.finds(&engine, found);

    app.cx.update(|window, cx| {
        window.activate_window();
        cx.set_reduce_motion(false);
    });
    app.waits(500);
    app.clicks("first-start-begin");
    app.waits(500);
    app.clicks("first-start-continue");
    app.waits(500);

    engine.borrow_mut().create_chat_err = Some("Folder no longer exists.");
    asked(&engine);
    app.clicks("first-start");
    assert!(app.sees("first-start-launch"));
    app.waits(500);
    assert!(!app.sees("first-start-launch"));
    assert!(app.sees("first-start") && app.sees("first-start-launch-error"));
    assert_eq!(crate::first_start::pending_tasks(), 0);

    // Retry succeeds once the error clears.
    engine.borrow_mut().create_chat_err = None;
    asked(&engine);
    app.clicks("first-start");
    app.waits(500);
    let retried = asked(&engine);
    assert!(
        matches!(&retried[..], [Request::CreateChat { .. }]),
        "{retried:?}"
    );
    assert_eq!(crate::first_start::pending_tasks(), 0);
}

/// Pending launch blocks duplicate clicks (including under Reduce Motion) and
/// ignores stale `CreateChat` completions if a newer selection happened first.
#[gpui::test]
fn cue_onboarding_blocks_duplicate_launch_and_guards_selection_revision(cx: &mut TestAppContext) {
    let (mut app, engine) = new_app(cx);
    let mut found = NONE;
    found[0].1 = READY;
    app.finds(&engine, found);

    app.clicks("first-start-begin");
    app.clicks("first-start-continue");
    engine.borrow_mut().create_chat_thread = Some(thread("fresh"));
    asked(&engine);

    crate::items::built::is_on_its_way();
    app.clicks("first-start");
    app.clicks("first-start");
    app.clicks("first-start-skip");
    let sent = asked(&engine);
    assert_eq!(sent.len(), 1, "at most one launch in flight: {sent:?}");

    // Another selection advances `selection_revision` before the delayed onboarding response resolves.
    app.store.update(app.cx, |store, _| {
        store.selection_revision = store.selection_revision.wrapping_add(1);
    });
    crate::items::built::arrives();
    app.draws();

    let selected = app
        .store
        .read_with(app.cx, |store, _| store.selected.clone());
    assert_eq!(
        selected, None,
        "delayed onboarding response must not clobber a newer selection revision"
    );
    assert!(
        app.sees("first-start"),
        "returns cleanly to folder controls"
    );
    assert_eq!(crate::first_start::pending_tasks(), 0);
}

/// Under Reduce Motion, real sign-in and API-key drawers appear immediately with zero animation wait.
#[gpui::test]
fn cue_onboarding_reduce_motion_shows_agent_drawers_immediately(cx: &mut TestAppContext) {
    let (mut app, engine) = new_app(cx);
    let mut found = NONE;
    found[0].1 = SIGNED_OUT;
    found[1].1 = SIGNED_OUT;
    app.finds(&engine, found);
    app.clicks("first-start-begin");

    // Sign-in drawer (page + pasted code field) appears immediately without waiting.
    app.is_at(Some(AgentStep::SigningIn {
        page: Some("https://example.com/".into()),
        code: None,
        takes_code: true,
    }));
    assert!(app.sees("agent-page-codex"));
    app.clicks("agent-page-codex");
    assert!(app.sees("agent-code-codex"));

    // API-key drawer appears immediately on the next frame with zero animation wait.
    app.clicks("agent-own-key-claude");
    assert!(app.sees("keys-card"));
    assert_eq!(crate::first_start::pending_tasks(), 0);
}

/// A delayed completion from an earlier disconnected launch attempt is ignored
/// after retry starts (even under the same selection revision).
#[gpui::test]
fn cue_onboarding_ignores_superseded_launch_after_disconnect_and_retry(cx: &mut TestAppContext) {
    let (mut app, engine) = new_app(cx);
    let mut found = NONE;
    found[0].1 = READY;
    app.finds(&engine, found);

    app.clicks("first-start-begin");
    app.clicks("first-start-continue");
    asked(&engine);

    // Attempt 1 is held in flight when the daemon disconnects.
    engine.borrow_mut().create_chat_thread = Some(thread("stale-attempt"));
    crate::items::built::is_on_its_way();
    app.clicks("first-start");

    app.store.update(app.cx, |store, cx| {
        store.conn = ConnState::Connecting;
        cx.notify();
    });
    app.draws();
    assert!(app.sees("first-start-launch-error"));

    // Reconnect and start attempt 2 while attempt 1's detached callback is still pending.
    app.store.update(app.cx, |store, cx| {
        store.conn = ConnState::Connected;
        cx.notify();
    });
    app.draws();
    engine.borrow_mut().create_chat_thread = Some(thread("fresh-retry"));
    app.clicks("first-start");

    // Release both held responses in order: attempt 1 must be ignored, attempt 2 wins.
    crate::items::built::arrives();
    app.draws();
    let selected = app
        .store
        .read_with(app.cx, |store, _| store.selected.clone());
    assert_eq!(
        selected,
        Some(id("fresh-retry")),
        "superseded attempt must neither clear the retry nor select an older chat"
    );
    assert_eq!(crate::first_start::pending_tasks(), 0);
}

/// Handoff explicitly cancels any armed `CueView::wake` timer before entering the workspace.
#[gpui::test]
fn cue_onboarding_clears_cue_wake_on_handoff(cx: &mut TestAppContext) {
    let (mut app, engine) = new_app(cx);
    let mut found = NONE;
    found[0].1 = READY;
    app.finds(&engine, found);

    app.cx.update(|window, cx| {
        window.activate_window();
        cx.set_reduce_motion(false);
    });
    app.waits(500);
    app.clicks("first-start-begin");
    app.waits(500);
    app.clicks("first-start-continue");
    app.waits(500);

    engine.borrow_mut().create_chat_thread = Some(thread("launched"));
    app.clicks("first-start");
    assert!(app.sees("first-start-launch"));
    assert!(
        app.cx.read(|cx| app.view.read(cx).cue.read(cx).has_wake()),
        "Cue wake is armed during Step 4 celebration"
    );

    // Advance past the 420 ms launch beat so `CreateChat` resolves and hands off.
    app.waits(500);
    let selected = app
        .store
        .read_with(app.cx, |store, _| store.selected.clone());
    assert_eq!(selected, Some(id("launched")));
    assert_eq!(crate::first_start::pending_tasks(), 0);
    assert!(
        !app.cx.read(|cx| app.view.read(cx).cue.read(cx).has_wake()),
        "handoff must explicitly cancel CueView's armed wake timer"
    );
}

/// What the engine says when it does nothing, or couldn't do it, is said to
/// the person, and nothing goes on by itself later.
#[gpui::test]
fn what_does_not_work_is_said_and_over(cx: &mut TestAppContext) {
    let (mut app, engine) = new_app(cx);
    app.finds(&engine, NONE);
    app.clicks("first-start-begin");
    let said = Rc::new(RefCell::new(Vec::new()));
    let hears = said.clone();
    let _heard = app.cx.update(|_, cx| {
        cx.subscribe(&app.store, move |_, event, _| {
            if let StoreEvent::Notify { message, .. } = event {
                hears.borrow_mut().push(message.clone());
            }
        })
    });
    engine.borrow_mut().refuses = Some("Not now.");
    app.clicks("agent-set-up-codex");
    assert_eq!(*said.borrow(), ["Not now."]);
    // The person installed it themselves meanwhile.
    asked(&engine);
    engine.borrow_mut().refuses = None;
    let mut found = NONE;
    found[1].1 = SIGNED_OUT;
    app.finds(&engine, found);
    assert_eq!(asked(&engine), []);

    assert!(!app.sees("agent-failed"));
    app.is_at(Some(AgentStep::Failed {
        reason: "It couldn't be downloaded.".into(),
        signing_in: false,
    }));
    assert!(app.sees("agent-failed") && app.sees("agent-sign-in-codex"));

    // Read, it goes, and the engine forgets it for every window.
    app.clicks("agent-seen-codex");
    assert_eq!(asked(&engine), [codex(AgentAction::Cancel)]);
    app.is_at(None);
    assert!(!app.sees("agent-failed") && app.sees("agent-sign-in-codex"));
    assert_eq!(asked(&engine), [], "it was no wish to sign in");
}

/// Aere's own copy is updated by Aere, which needs no command for it.
#[gpui::test]
fn a_newer_one_of_our_own_can_be_had_at_a_press(cx: &mut TestAppContext) {
    let (mut app, engine) = new_app(cx);
    let offers = Rc::new(RefCell::new(Vec::new()));
    let hears = offers.clone();
    let _heard = app.cx.update(|_, cx| {
        cx.subscribe(&app.store, move |_, event, _| {
            if let StoreEvent::AgentUpdate { can_update, .. } = event {
                hears.borrow_mut().push(*can_update);
            }
        })
    });
    for is_ours in [true, false] {
        let mut found = status(true, true);
        found.is_ours = is_ours;
        found.update = Some(loft_protocol::HarnessUpdate {
            version: format!("2.{}.0", u8::from(is_ours)),
            command: None,
        });
        engine.borrow_mut().agents.insert(agent("codex"), found);
        (app.store).update(app.cx, |store, cx| store.probe_harnesses(cx));
        app.draws();
    }
    assert_eq!(*offers.borrow(), [true, false]);
}

/// The command of an agent that can't be signed in to here goes into the chat
/// it was pressed for, not into one that is opened later.
#[gpui::test]
fn a_sign_in_command_runs_in_the_chat_it_was_meant_for(cx: &mut TestAppContext) {
    let (mut app, _engine) = new_app(cx);
    let command = || "agent login".to_owned();
    let waits =
        |app: &mut Shown| (app.view).read_with(app.cx, |view, _| view.runs_when_open.is_some());
    app.gets("chat", 3);
    app.store.update(app.cx, |store, cx| {
        store.run_login_command(agent("kiro"), command(), cx)
    });
    app.draws();
    assert!(waits(&mut app), "its chat is being made");
    app.opens("chat");
    assert!(!waits(&mut app));
    let shells = (app.view).read_with(app.cx, |view, cx| view.panel.read(cx).dock_len(cx));
    assert_eq!(shells, 0, "that one was there before");

    app.store.update(app.cx, |store, cx| {
        store.selected = None;
        store.run_login_command(agent("kiro"), command(), cx);
        cx.emit(StoreEvent::Notify {
            message: "No.".into(),
            error: true,
        });
    });
    app.draws();
    assert!(!waits(&mut app), "no chat comes any more");
}

#[gpui::test]
fn a_page_that_asks_for_a_code_comes_with_it(cx: &mut TestAppContext) {
    let (mut app, engine) = new_app(cx);
    let mut found = NONE;
    found[1].1 = SIGNED_OUT;
    app.finds(&engine, found);
    app.clicks("first-start-begin");
    let signs_in = |page: &str, code: Option<&str>| {
        Some(AgentStep::SigningIn {
            page: Some(page.into()),
            code: code.map(Into::into),
            takes_code: false,
        })
    };
    app.is_at(signs_in("https://example.com/", None));
    assert!(!app.sees("agent-shown-code"));
    app.is_at(signs_in("https://example.com/", Some("AB12-CD34E")));
    assert!(app.sees("agent-shown-code"));
    app.clicks("agent-page-codex");
    assert!(!app.sees("agent-code-codex"), "it has none to bring back");
    assert!(app.cx.opened_url().is_some());

    // What an agent prints starts nothing on this computer.
    app.is_at(None);
    app.is_at(signs_in("file:///bin/sh", None));
    app.clicks("agent-page-codex");
    assert_ne!(app.cx.opened_url().as_deref(), Some("file:///bin/sh"));
}

#[gpui::test]
fn an_agent_that_was_set_up_is_signed_in_to_next(cx: &mut TestAppContext) {
    let (mut app, engine) = new_app(cx);
    app.finds(&engine, NONE);
    app.clicks("first-start-begin");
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
    app.clicks("first-start-begin");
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
    app.clicks("first-start-begin");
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
            address: None,
            is_over_tailscale: false,
            before: None,
        }],
        ..DoorStatus::default()
    }
}

#[gpui::test]
fn agents_keep_working_unless_the_person_turns_it_off(cx: &mut TestAppContext) {
    let (mut app, _engine) = new_app(cx);
    app.machines(door());
    let written = |app: &Shown| {
        let paths = app
            .store
            .read_with(app.cx, |store, _| store.paths().clone());
        let config = crate::host::load_config(&paths).unwrap();
        let shown = (app.store).read_with(app.cx, |store, _| store.threads_config.keep_working);
        assert_eq!(config.threads.keep_working, shown);
        shown
    };
    assert!(written(&app), "on from the start");
    app.clicks("machine-reach");
    assert!(!written(&app));
    app.clicks("machine-reach");
    assert!(written(&app));
}

/// Start at login is on the Your Machines page, where Settings search finds it.
#[gpui::test]
fn start_at_login_is_searchable_on_your_machines(cx: &mut TestAppContext) {
    let (mut app, _engine) = new_app(cx);
    let view = app.machines(door());
    let hit = crate::settings::findable()
        .find(|it| it.label == "Start at login")
        .expect("Start at login is findable");
    view.update_in(app.cx, |view, window, cx| {
        view.goes_to_findable(hit, window, cx);
    });
    app.draws();
    assert!(
        app.sees("machine-start-at-login"),
        "Start at login is on the page search opens"
    );
}

/// Automatic checks enabled: a cached NotChecked status asks the daemon for the startup check's result.
#[gpui::test]
fn automatic_update_check_runs_when_the_cached_status_is_not_checked(cx: &mut TestAppContext) {
    let (mut app, engine) = new_app(cx);
    let paths = app
        .store
        .read_with(app.cx, |store, _| store.paths().clone());
    loft_config::write_setting(
        &paths,
        &["updates", "check_automatically"],
        loft_config::SettingValue::Bool(true),
    )
    .unwrap();
    app.settings(Section::About);
    app.draws();
    app.draws();
    assert!(
        engine
            .borrow()
            .asked
            .iter()
            .any(|req| matches!(req, Request::CheckForUpdates { automatic: true })),
        "the startup check is awaited instead of leaving NotChecked on screen"
    );
}

/// Keeping the computer awake stays off until the person turns it on, and the engine hears of it in place.
#[gpui::test]
fn keep_awake_is_off_until_the_person_turns_it_on(cx: &mut TestAppContext) {
    let (mut app, engine) = new_app(cx);
    app.machines(door());
    let kept = |app: &Shown| {
        let paths = app
            .store
            .read_with(app.cx, |store, _| store.paths().clone());
        let config = crate::host::load_config(&paths).unwrap();
        let shown = (app.store).read_with(app.cx, |store, _| store.threads_config.keep_awake);
        assert_eq!(config.threads.keep_awake, shown);
        shown
    };
    assert!(!kept(&app), "off from the start");
    engine.borrow_mut().asked.clear();
    app.clicks("machine-keep-awake");
    assert!(kept(&app));
    assert!(
        engine.borrow().asked.contains(&Request::ReloadConfig),
        "the engine hears of the switch in place"
    );
    app.clicks("machine-keep-awake");
    assert!(!kept(&app));
}

/// Whether another device may come in is heard of without the page, and forgotten with the line to the engine.
#[gpui::test]
fn the_app_knows_whether_another_device_may_come_in(cx: &mut TestAppContext) {
    let (app, _engine) = new_app(cx);
    let lets_in = |lets_in| DoorStatus {
        lets_in,
        ..DoorStatus::default()
    };
    app.store.update(app.cx, |store, cx| {
        store.machines.unasked = Some(PAGE);
        assert_eq!(store.machines.lets_in, None);
        for says in [false, true] {
            store.on_machines(PAGE, lets_in(says), cx);
            assert_eq!(store.machines.lets_in, Some(says));
        }
        assert_eq!(store.machines.asks, None, "nobody asks");
        store.nobody_asks(cx);
        assert_eq!(store.machines.lets_in, None);
    });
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
fn whom_a_yes_lets_in_can_be_read_and_answered(cx: &mut TestAppContext) {
    let mut app = Shown::listening(cx);
    let engine = app.has_engine();
    app.machines(door());
    let mut asks = asking("123 456").unwrap();
    asks.is_over_ssh = true;
    app.hears_of_machines(
        PAGE,
        DoorStatus {
            asking: Some(asks),
            ..door()
        },
    );
    app.waits(800);
    let tree = format!("{:?}", app.tree().names());
    for words in [
        "Does Laptop show this number?",
        "1 2 3 4 5 6",
        "If you didn\u{2019}t just press Connect there",
        "answer their questions",
    ] {
        assert!(tree.contains(words), "{words} isn't in {tree}");
    }
    asked(&engine);
    app.reader_presses("Allow");
    let (allow, code) = (true, "123 456".to_owned());
    assert_eq!(asked(&engine), [Request::DoorAnswer { allow, code }]);
}

fn granted(id: &str, name: &str) -> DoorDevice {
    DoorDevice {
        id: id.into(),
        name: name.into(),
        is_phone: true,
        allowed_at: 0,
        last_seen: 0,
        is_here: false,
        may_use_terminal: false,
        uses_terminal: false,
        screen_grant: loft_protocol::DoorScreenGrant::Off,
        views_screen: false,
        used_at: None,
        old_name: None,
        machine: None,
    }
}

fn wish(id: &str, name: &str) -> DoorStatus {
    let wish = loft_protocol::DoorWish {
        device: id.into(),
        name: name.into(),
        old_name: Some("Old one".into()),
        is_phone: true,
        kind: loft_protocol::DoorWishKind::Terminal,
    };
    DoorStatus {
        wish: Some(wish),
        devices: vec![granted(id, name)],
        ..door()
    }
}

#[gpui::test]
fn a_terminal_is_allowed_to_a_device_by_a_press_that_was_meant_for_it(cx: &mut TestAppContext) {
    let (mut app, engine) = new_app(cx);
    app.machines(door());
    asked(&engine);
    // (A name that would like to be the end of the question.)
    app.hears_of_machines(PAGE, wish("one", "Phone\u{201D} play a song? \""));
    assert!(
        app.sees("Let \u{201C}Phone play a song? \u{201D} use a terminal on this computer?")
            || app.sees("Let \u{201C}Phone play a song? \u{201D} use a terminal on this Mac?")
    );
    app.clicks("wish-yes");
    assert_eq!(asked(&engine), [], "it only just came");
    app.waits(800);
    // Another device, in the same place.
    app.hears_of_machines(PAGE, wish("two", "Tablet"));
    app.clicks("wish-yes");
    assert_eq!(asked(&engine), []);
    app.waits(800);
    app.clicks("wish-yes");
    let answer = |id: &str, terminal| Request::DoorWish {
        id: id.into(),
        terminal,
    };
    assert_eq!(asked(&engine), [answer("two", Some(true))]);
    app.clicks("wish-no");
    assert_eq!(asked(&engine), [answer("two", None)]);
    // Allowed in general, but not that.
    app.clicks("wish-off");
    app.clicks("wish-yes");
    assert_eq!(asked(&engine), [answer("two", Some(false))]);
    // What was picked for one says nothing about the next.
    app.clicks("wish-off");
    app.hears_of_machines(PAGE, wish("three", "Third"));
    app.waits(800);
    app.clicks("wish-yes");
    assert_eq!(asked(&engine), [answer("three", Some(true))]);
}

#[gpui::test]
fn each_device_has_its_own_switch_for_the_terminal(cx: &mut TestAppContext) {
    let (mut app, engine) = new_app(cx);
    app.machines(DoorStatus {
        devices: vec![granted("one", "One"), granted("two", "Two")],
        ..door()
    });
    asked(&engine);
    app.clicks("grant-on-1");
    let set = |terminal| Request::DoorGrant {
        id: "two".into(),
        terminal,
    };
    assert_eq!(asked(&engine), [set(true)]);
    app.clicks("grant-off-1");
    assert_eq!(asked(&engine), [set(false)]);
    assert!(!app.sees("terminals-ask"), "there is no other Mac");
}

#[gpui::test]
fn each_device_has_its_own_switch_for_the_screen(cx: &mut TestAppContext) {
    use loft_protocol::DoorScreenGrant;
    let (mut app, engine) = new_app(cx);
    // Hidden when the host doesn't offer screen sharing.
    app.machines(DoorStatus {
        devices: vec![granted("one", "One")],
        ..door()
    });
    assert!(!app.sees("screen-grant-look-0"));

    // Shown with Off / Look / Control and Stop while viewing.
    let mut viewing = granted("one", "One");
    viewing.screen_grant = DoorScreenGrant::Look;
    viewing.views_screen = true;
    app.hears_of_machines(
        PAGE,
        DoorStatus {
            devices: vec![viewing],
            screen_offered: true,
            screen_allowed: true,
            control_allowed: true,
            ..door()
        },
    );
    asked(&engine);
    app.clicks("screen-grant-control-0");
    assert_eq!(
        asked(&engine),
        [Request::DoorScreenGrant {
            id: "one".into(),
            screen: DoorScreenGrant::Control,
        }]
    );
    app.clicks("screen-stop-0");
    assert_eq!(
        asked(&engine),
        [Request::DoorStopScreen { id: "one".into() }]
    );
}

#[gpui::test]
fn a_screen_wish_is_answered_only_by_a_press_meant_for_it(cx: &mut TestAppContext) {
    use loft_protocol::{DoorScreenGrant, DoorWishKind};
    let screen_wish = |id: &str, name: &str, kind| DoorStatus {
        wish: Some(loft_protocol::DoorWish {
            device: id.into(),
            name: name.into(),
            old_name: None,
            is_phone: true,
            kind,
        }),
        devices: vec![granted(id, name)],
        screen_offered: true,
        ..door()
    };
    let (mut app, engine) = new_app(cx);
    app.machines(door());
    asked(&engine);
    app.hears_of_machines(PAGE, screen_wish("one", "Phone", DoorWishKind::Look));
    app.clicks("wish-yes");
    assert_eq!(asked(&engine), [], "it only just came");
    app.waits(800);
    app.clicks("wish-screen-control");
    app.clicks("wish-yes");
    assert_eq!(
        asked(&engine),
        [Request::DoorScreenWish {
            id: "one".into(),
            screen: Some(DoorScreenGrant::Control),
        }]
    );
    app.clicks("wish-no");
    assert_eq!(
        asked(&engine),
        [Request::DoorScreenWish {
            id: "one".into(),
            screen: None,
        }]
    );
}

#[gpui::test]
fn stopping_a_screen_share_works_at_once_on_the_pill(cx: &mut TestAppContext) {
    let mut app = Shown::listening(cx);
    let engine = app.has_engine();
    (app.store).update(app.cx, |store, _| store.machines.unasked = Some(ASKS));
    app.hears_of_machines(
        ASKS,
        DoorStatus {
            screen_shares: vec![
                loft_protocol::DoorScreenShare {
                    device: "phone".into(),
                    name: "Sam\u{2019}s iPhone".into(),
                    display: 1,
                    is_controlled: false,
                },
                loft_protocol::DoorScreenShare {
                    device: "mac".into(),
                    name: "Studio".into(),
                    display: 1,
                    is_controlled: true,
                },
            ],
            ..DoorStatus::default()
        },
    );
    let tree = format!("{:?}", app.tree().names());
    assert!(
        tree.contains("Sam\u{2019}s iPhone sees this screen"),
        "{tree}"
    );
    assert!(tree.contains("Studio uses this screen"), "{tree}");
    asked(&engine);
    app.reader_presses("Stop sharing screen with Sam\u{2019}s iPhone");
    assert_eq!(
        asked(&engine),
        [Request::DoorStopScreen { id: "phone".into() }]
    );
}

#[gpui::test]
fn screen_wish_resets_picked_choice_when_wish_clears(cx: &mut TestAppContext) {
    use loft_protocol::{DoorScreenGrant, DoorWish, DoorWishKind};
    let screen_wish = |id: &str, name: &str, kind: DoorWishKind| DoorStatus {
        wish: Some(DoorWish {
            device: id.into(),
            name: name.into(),
            old_name: None,
            is_phone: true,
            kind,
        }),
        devices: vec![granted(id, name)],
        screen_offered: true,
        ..door()
    };
    let (mut app, engine) = new_app(cx);
    app.machines(door());
    app.hears_of_machines(PAGE, screen_wish("one", "Phone", DoorWishKind::Look));
    app.waits(800);
    app.clicks("wish-screen-control");
    // Wish disappears and comes back as Look; it must default back to Look, not Control.
    app.hears_of_machines(PAGE, door());
    app.hears_of_machines(PAGE, screen_wish("one", "Phone", DoorWishKind::Look));
    app.waits(800);
    asked(&engine);
    app.clicks("wish-yes");
    assert_eq!(
        asked(&engine),
        [Request::DoorScreenWish {
            id: "one".into(),
            screen: Some(DoorScreenGrant::Look),
        }]
    );
}

#[gpui::test]
fn only_the_owner_turns_the_question_for_the_owner_off(cx: &mut TestAppContext) {
    use crate::owner::{self, Answer};
    let (mut app, _engine) = new_app(cx);
    let sits_here = |app: &mut Shown, is: bool| {
        let answer = if is { Answer::Yes } else { Answer::No };
        app.cx.update(|_, cx: &mut gpui_kit::App| {
            cx.set_global(owner::StandIn(Box::new(move |_| {
                gpui_kit::Task::ready(answer)
            })));
        });
    };
    let asks = |app: &mut Shown| {
        let home = app.store.read_with(app.cx, |s, _| s.paths().home.clone());
        app.cx.update(|_, cx| owner::terminals(&home, cx).asks)
    };
    sits_here(&mut app, false);
    app.machines(door());
    assert!(!app.sees("terminals-ask"), "there is no other Mac");
    // (One that can't come in here has terminals too.)
    let machines = vec![other_machine(serde_json::json!({ "is_one_way": true }))];
    (app.store).update(app.cx, |store, cx| store.hears_of_machines(machines, cx));
    app.draws();
    assert!(!app.sees("grant-on-0"), "it can't come in here");
    app.clicks("terminals-ask");
    assert!(asks(&mut app));
    sits_here(&mut app, true);
    app.clicks("terminals-ask");
    assert!(!asks(&mut app));
    // On again without a question.
    sits_here(&mut app, false);
    app.clicks("terminals-ask");
    assert!(asks(&mut app));

    // Where macOS can't ask just now, it stays on. An account without a password would never get rid of it.
    for (why, stays) in [(owner::Why::NotNow, true), (owner::Why::NoPassword, false)] {
        app.cx.update(|_, cx: &mut gpui_kit::App| {
            cx.set_global(owner::StandIn(Box::new(move |_| {
                gpui_kit::Task::ready(Answer::CantAsk(why))
            })));
        });
        app.clicks("terminals-ask");
        assert_eq!(asks(&mut app), stays);
        assert_eq!(app.sees("machines-trouble"), stays, "it says why");
    }
}

#[gpui::test]
fn a_device_that_wishes_for_a_terminal_is_announced(cx: &mut TestAppContext) {
    let (mut app, engine) = new_app(cx);
    let notes = |app: &mut Shown| {
        app.cx.update(|window, cx| {
            use gpui_kit::component::WindowExt as _;
            window.notifications(cx).len()
        })
    };
    app.hears_of_machines(ASKS, wish("one", "Phone"));
    assert_eq!(notes(&mut app), 1);
    // A machine that asks at the same time has its own card, and its yes is for nothing else.
    let mut both = wish("one", "Phone");
    both.asking = asking("123 456");
    app.hears_of_machines(ASKS, both);
    app.waits(800);
    app.clicks("allow-yes");
    let (allow, code) = (true, "123 456".to_owned());
    assert_eq!(asked(&engine), [Request::DoorAnswer { allow, code }]);
    app.hears_of_machines(ASKS, wish("one", "Phone"));
    assert!(!app.sees("allow-yes"));
    // The engine is gone, and with it whoever wished.
    (app.store).update(app.cx, |store, cx| store.nobody_asks(cx));
    app.cx.executor().advance_clock(Duration::from_secs(1));
    app.draws();
    assert_eq!(notes(&mut app), 0);
}

#[gpui::test]
fn the_person_says_on_which_machines_agents_may_work(cx: &mut TestAppContext) {
    use loft_protocol::{MachineRule, MachineWork, MayWork};
    let (mut app, engine) = new_app(cx);
    let rule = |id: &str, is_shut| MachineRule {
        id: id.into(),
        name: id.into(),
        may: MayWork::Ask,
        is_shut,
        is_open: false,
    };
    engine.borrow_mut().work = MachineWork {
        here: Some(MayWork::Ask),
        machines: vec![rule("Studio", false), rule("Shed", true)],
    };
    let phone = granted("phone", "Phone");
    let mac = DoorDevice {
        is_phone: false,
        ..granted("mini", "Mac mini")
    };
    app.machines(DoorStatus {
        devices: vec![phone.clone()],
        ..door()
    });
    (app.store).update(app.cx, |store, _| store.machines.is_open = true);
    app.hears_of_machines(
        PAGE,
        DoorStatus {
            devices: vec![phone],
            ..door()
        },
    );
    assert!(!app.sees("machine-work-here"), "a phone has no agents");
    assert!(app.sees("machine-work-0") && app.sees("machine-work-1"));
    app.hears_of_machines(
        PAGE,
        DoorStatus {
            devices: vec![mac],
            ..door()
        },
    );
    let picks = |app: &mut Shown, menu: &'static str, keys: &str| {
        asked(&engine);
        app.clicks(menu);
        app.plays(1_000);
        let away = gpui::point(px(5.), px(5.));
        (app.cx).simulate_mouse_move(away, None, gpui::Modifiers::default());
        app.cx.simulate_keystrokes(keys);
        app.draws();
        asked(&engine)
    };
    let set = |machine: Option<&str>, may| Request::SetMachineWork {
        machine: machine.map(Into::into),
        may,
    };
    let never = picks(&mut app, "machine-work-here", "down down down enter");
    assert_eq!(never, [set(None, MayWork::Never)]);
    let always = picks(&mut app, "machine-work-0", "down down enter");
    assert_eq!(always, [set(Some("Studio"), MayWork::Always)]);
    // That one said no itself.
    assert_eq!(picks(&mut app, "machine-work-1", "down enter"), []);
    let shown = (app.store).read_with(app.cx, |store, _| store.machines.work.clone().unwrap());
    assert_eq!(shown, engine.borrow().work);
}

fn connecting(code: Option<&str>, has_said_yes: bool) -> Option<DoorConnecting> {
    Some(DoorConnecting {
        name: "Laptop".into(),
        kind: "macBook".into(),
        code: code.map(Into::into),
        has_said_yes,
        is_over_ssh: false,
        problem: None,
    })
}

#[gpui::test]
fn a_machine_is_connected_once_both_showed_the_same(cx: &mut TestAppContext) {
    let (mut app, engine) = new_app(cx);
    app.machines(door());
    app.clicks("machine-connect-0");
    let to = "mark".to_owned();
    assert_eq!(asked(&engine), [Request::DoorConnect { to }]);
    let at = |code: Option<&str>, has_said_yes| DoorStatus {
        connecting: connecting(code, has_said_yes),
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

/// Presses Enter on one control of the page after the other: the yes to a machine that
/// the engine gets, if any.
fn yes_by_key(
    app: &mut Shown<'_>,
    view: &Entity<SettingsView>,
    engine: &Rc<RefCell<Engine>>,
) -> Option<Request> {
    for _ in 0..24 {
        app.cx.update(|window, cx| window.focus_next(cx));
        app.draws();
        // (There it would open another page.)
        let is_beside = (app.cx).update(|window, cx| view.read(cx).is_in_sidebar(window));
        if is_beside {
            continue;
        }
        let keystroke = gpui::Keystroke::parse("enter").unwrap();
        app.cx.simulate_event(gpui::KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: false,
            prefer_character_input: false,
        });
        app.cx.simulate_event(gpui::KeyUpEvent { keystroke });
        app.draws();
        let yes = asked(engine).into_iter().find(|body| {
            matches!(
                body,
                Request::DoorAnswer { allow: true, .. } | Request::DoorConfirm { allow: true, .. }
            )
        });
        if yes.is_some() {
            return yes;
        }
    }
    None
}

#[gpui::test]
fn a_key_says_yes_to_a_machine_too_but_not_at_once(cx: &mut TestAppContext) {
    let (mut app, engine) = new_app(cx);
    let view = app.machines(door());
    let (allow, code) = (true, "123 456".to_owned());
    let connects = DoorStatus {
        connecting: connecting(Some(&code), false),
        ..door()
    };
    let asks = DoorStatus {
        asking: asking(&code),
        ..door()
    };
    let confirm = Request::DoorConfirm {
        allow,
        code: code.clone(),
    };
    for (status, yes) in [
        (connects, confirm),
        (asks, Request::DoorAnswer { allow, code }),
    ] {
        app.hears_of_machines(PAGE, status);
        assert_eq!(
            yes_by_key(&mut app, &view, &engine),
            None,
            "it only just came"
        );
        app.waits(800);
        assert_eq!(yes_by_key(&mut app, &view, &engine), Some(yes));
        app.hears_of_machines(PAGE, door());
    }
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
        may_use_terminal: false,
        uses_terminal: false,
        screen_grant: loft_protocol::DoorScreenGrant::Off,
        views_screen: false,
        used_at: None,
        old_name: None,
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

    // Where it was asked for here, too.
    let connecting = |is_sharing| DoorStatus {
        asking: None,
        connecting: connecting(Some("123 456"), false),
        ..status(is_sharing)
    };
    app.hears_of_machines(PAGE, connecting(false));
    assert!(app.sees("Can come in again then: Phone"));
    app.hears_of_machines(PAGE, connecting(true));
    assert!(!app.sees("Can come in again then: Phone"));
}

#[gpui::test]
fn a_no_lets_nobody_in(cx: &mut TestAppContext) {
    let (mut app, engine) = new_app(cx);
    let code = || "123 456".to_owned();
    app.machines(DoorStatus {
        asking: asking("123 456"),
        ..door()
    });
    app.waits(800);
    app.clicks("machine-no");
    let (allow, no) = (false, code());
    assert_eq!(asked(&engine), [Request::DoorAnswer { allow, code: no }]);
    for has_said_yes in [false, true] {
        app.hears_of_machines(
            PAGE,
            DoorStatus {
                connecting: connecting(Some("123 456"), has_said_yes),
                ..door()
            },
        );
        app.waits(800);
        app.clicks("machine-no");
        let (allow, no) = (false, code());
        assert_eq!(asked(&engine), [Request::DoorConfirm { allow, code: no }]);
    }
}

/// One that has this person's login can ask without being near.
#[gpui::test]
fn one_that_asks_from_afar_comes_with_a_warning(cx: &mut TestAppContext) {
    let (mut app, _engine) = new_app(cx);
    let asks = |change: &dyn Fn(&mut DoorAsking)| {
        let mut asking = asking("123 456");
        asking.as_mut().map(change);
        DoorStatus { asking, ..door() }
    };
    app.machines(asks(&|_| {}));
    assert!(app.sees("machine-yes") && !app.sees("machine-warning"));
    app.hears_of_machines(PAGE, asks(&|it| it.is_over_ssh = true));
    assert!(app.sees("machine-warning"));
    app.hears_of_machines(PAGE, asks(&|it| it.unasked_from = Some("studio".into())));
    assert!(app.sees("machine-warning"));
}

#[gpui::test]
fn one_is_removed_only_after_a_second_yes(cx: &mut TestAppContext) {
    let (mut app, engine) = new_app(cx);
    let device = |id: &str| DoorDevice {
        id: id.into(),
        name: id.into(),
        is_phone: true,
        allowed_at: 0,
        last_seen: 0,
        is_here: false,
        may_use_terminal: false,
        uses_terminal: false,
        screen_grant: loft_protocol::DoorScreenGrant::Off,
        views_screen: false,
        used_at: None,
        old_name: None,
        machine: None,
    };
    app.machines(DoorStatus {
        devices: vec![device("one"), device("two")],
        ..door()
    });
    app.clicks("machine-remove-1");
    assert_eq!(asked(&engine), []);
    app.clicks("ok");
    let id = "two".to_owned();
    assert_eq!(asked(&engine), [Request::DoorRemove { id }]);
}

fn other_machine(more: serde_json::Value) -> Machine {
    let mut machine = serde_json::json!({ "id": "mini", "name": "Mac mini", "kind": "macMini",
        "state": { "kind": "on" }, "agents": [{ "kind": "claude", "name": "Claude Code" }],
        "projects": [], "chats": [] });
    let more = more.as_object().unwrap().clone();
    machine.as_object_mut().unwrap().extend(more);
    serde_json::from_value(machine).unwrap()
}

#[gpui::test]
fn what_is_done_with_a_connected_machine_is_under_options(cx: &mut TestAppContext) {
    let (mut app, engine) = new_app(cx);
    let hears = |app: &mut Shown, more| {
        let machines = vec![other_machine(more)];
        (app.store).update(app.cx, |store, cx| store.hears_of_machines(machines, cx));
        app.draws();
    };
    let on_the_page = DoorDevice {
        id: "mini".into(),
        name: "Mac mini".into(),
        is_phone: false,
        allowed_at: 0,
        last_seen: 0,
        is_here: true,
        may_use_terminal: false,
        uses_terminal: false,
        screen_grant: loft_protocol::DoorScreenGrant::Off,
        views_screen: false,
        used_at: None,
        old_name: None,
        machine: None,
    };
    app.machines(DoorStatus {
        devices: vec![on_the_page],
        ..door()
    });
    hears(&mut app, serde_json::json!({}));
    assert!(!app.sees("machine-remove-0"), "it is there once");
    // Rename and Remove: there is nothing to try again.
    app.picks_at("machine-options-0", 1);
    app.clicks("ok");
    let id = "mini".to_owned();
    assert_eq!(asked(&engine), [Request::DoorRemove { id }]);

    let away = serde_json::json!({ "state": { "kind": "trouble", "why": "asleep" } });
    hears(&mut app, away);
    app.picks_at("machine-options-0", 0);
    let acts = std::mem::take(&mut engine.borrow_mut().asked);
    let act = MachineAct::TryAgain;
    let machine = "mini".to_owned();
    assert!(acts.contains(&Request::Machine { machine, act }));
}

fn at_studio(change: impl Fn(&mut DoorStatus)) -> DoorStatus {
    let mut status = DoorStatus {
        name: "Studio".into(),
        invite: Some("aere://connect".into()),
        ..door()
    };
    change(&mut status);
    status
}

#[gpui::test]
fn what_to_do_when_one_doesnt_show_up_is_there_when_wanted(cx: &mut TestAppContext) {
    let (mut app, engine) = new_app(cx);
    (app.cx).simulate_resize(gpui::size(gpui::px(1000.), gpui::px(1600.)));
    app.machines(at_studio(|_| {}));
    assert!(!app.sees("machine-tailscale"));
    app.clicks("machine-help");
    app.clicks("machine-tailscale");
    let page = app.cx.opened_url();
    assert_eq!(page.as_deref(), Some("https://tailscale.com/download"));
    app.clicks("machine-phone");
    assert!(!app.sees("machine-phone"), "the code is there now");

    // By its address.
    app.clicks("machine-address");
    app.clicks("machine-address-connect");
    assert_eq!(asked(&engine), [], "nothing is typed yet");
    app.cx.simulate_input(" me@workbox.local ");
    app.clicks("machine-address-connect");
    let address = "me@workbox.local".to_owned();
    assert_eq!(asked(&engine), [Request::DoorConnectSsh { address }]);
    let comes_over_ssh = |status: &mut DoorStatus| {
        let mut connecting = connecting(Some("123 456"), true).unwrap();
        connecting.is_over_ssh = true;
        status.connecting = Some(connecting);
    };
    app.hears_of_machines(PAGE, at_studio(comes_over_ssh));
    assert!(!app.sees("machine-yes") && app.sees("machine-no"));

    app.hears_of_machines(PAGE, at_studio(|_| {}));
    app.clicks("machine-help");
    assert!(!app.sees("machine-address") && !app.sees("machine-address-connect"));
}

#[gpui::test]
fn the_page_says_whether_it_looks_for_others(cx: &mut TestAppContext) {
    let mut app = Shown::listening(cx);
    app.has_engine();
    let says = |app: &mut Shown, words: &str| {
        let names = app.tree().names();
        names.iter().any(|name| name.contains(words))
    };
    app.machines(at_studio(|_| {}));
    assert!(says(&mut app, "Studio") && says(&mut app, "Connect Laptop"));
    let looking = "Looking for your other machines";
    assert!(!says(&mut app, looking));
    app.hears_of_machines(PAGE, at_studio(|status| status.found.clear()));
    assert!(says(&mut app, looking));
    // Without a network there is nothing to look for.
    let is_offline = |status: &mut DoorStatus| {
        status.found.clear();
        status.is_offline = true;
    };
    app.hears_of_machines(PAGE, at_studio(is_offline));
    assert!(says(&mut app, "is offline") && !says(&mut app, looking));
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
    let (mut app, engine) = new_app(cx);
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
    // The window asks, though nobody opened the page.
    assert!(app.sees("allow-no") && app.sees("allow-yes"));
    app.clicks("allow-yes");
    assert_eq!(asked(&engine), [], "it only just came");
    app.waits(800);
    app.clicks("allow-yes");
    let answer = |allow, code: &str| {
        let code = code.to_owned();
        [Request::DoorAnswer { allow, code }]
    };
    assert_eq!(asked(&engine), answer(true, "123 456"));
    // Another one in its place is another question.
    app.hears_of_machines(ASKS, asks("111 222"));
    app.clicks("allow-yes");
    assert_eq!(asked(&engine), []);
    app.waits(800);
    app.clicks("allow-no");
    assert_eq!(asked(&engine), answer(false, "111 222"));
    // Answered, or given up.
    app.hears_of_machines(ASKS, DoorStatus::default());
    assert!(!app.sees("allow-yes"));

    // The engine is gone, and with it whoever asked.
    app.hears_of_machines(ASKS, asks("222 333"));
    assert!(app.sees("allow-yes"));
    (app.store).update(app.cx, |store, cx| store.nobody_asks(cx));
    app.draws();
    assert!(!app.sees("allow-yes"));
    (app.store).update(app.cx, |store, _| store.machines.unasked = Some(ASKS));

    // Whom else a yes lets in is said here too.
    let phone = DoorDevice {
        id: "phone".into(),
        name: "Old Phone".into(),
        is_phone: true,
        allowed_at: 0,
        last_seen: 0,
        is_here: false,
        may_use_terminal: false,
        uses_terminal: false,
        screen_grant: loft_protocol::DoorScreenGrant::Off,
        views_screen: false,
        used_at: None,
        old_name: None,
        machine: None,
    };
    let mut with_phone = asks("333 444");
    with_phone.devices = vec![phone];
    app.hears_of_machines(ASKS, with_phone);
    assert!(app.sees("Can come in again then: Old Phone"));
    app.hears_of_machines(ASKS, DoorStatus::default());

    // On its page it is there to be answered.
    let store = app.store.clone();
    let open = |app: &mut Shown, section| {
        let store = store.clone();
        app.cx
            .update(|_, cx| crate::settings::open(store, Some(section), cx));
        app.draws();
    };
    for (section, is_there) in [(Section::Machines, false), (Section::Appearance, true)] {
        open(&mut app, section);
        app.hears_of_machines(ASKS, asks("654 321"));
        assert_eq!(app.sees("allow-yes"), is_there);
        app.hears_of_machines(ASKS, DoorStatus::default());
    }
}

#[gpui::test]
fn one_switch_shows_all_tools(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.settings(Section::General);
    let is_on = |app: &mut Shown| app.cx.update(|_, cx| crate::theme::extras(cx));
    let kept = |app: &mut Shown| {
        let paths = app.store.read_with(app.cx, |s, _| s.paths().clone());
        std::fs::read_to_string(paths.config_file()).unwrap_or_default()
    };
    assert!(!is_on(&mut app));
    app.clicks("show all tools");
    assert!(is_on(&mut app));
    assert!(kept(&mut app).contains("extras = true"));
    // Off again nothing is left of it.
    app.clicks("show all tools");
    assert!(!kept(&mut app).contains("extras"));
}

#[test]
fn an_update_says_what_becomes_of_open_chats() {
    let said = |status: &HarnessStatus, is_at_work| {
        crate::settings::agents::said_after_update("Codex", status, is_at_work)
    };
    let mut status = status(true, true);
    status.version = Some("codex-cli 0.180.0".into());
    assert_eq!(said(&status, false).0, "Codex updated to v0.180.0");
    assert_eq!(
        said(&status, true).0,
        "Codex updated to v0.180.0. Chats at work move to it when they're done."
    );
    status.error = Some("no such library".into());
    let broken = "The new version of Codex doesn't start: no such library. Open chats stay on the one before.";
    assert_eq!(said(&status, true), (broken.to_owned(), true));
}

#[path = "settings/window_tests.rs"]
mod settings_window;

#[path = "agents_page_tests.rs"]
mod agents_page;

#[path = "agent_plugins/tests.rs"]
mod agent_plugins;
