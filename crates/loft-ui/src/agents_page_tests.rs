// Changed for Aere Agents: new here.
//! Settings ▸ Agents, as the person goes through it: the agents and their accounts, their own keys, and how chats start.

use super::*;
use loft_protocol::{
    AccountState, AgentAccount, KeyAnswer, KeyChange, KeyCheck, KeyService, LocalServer,
    ServiceKey, ServiceKeys, SignInWay,
};

/// The menu that adds one begins with the agents that take a key.
const KEYS: usize = 3;

type Said = Rc<RefCell<Answers>>;

/// What the stand-in for the engine says on this page.
#[derive(Default)]
struct Answers {
    engine: Rc<RefCell<Engine>>,
    accounts: HashMap<String, Vec<AgentAccount>>,
    keys: ServiceKeys,
    /// To the changes of keys, one after the other. None: it doesn't answer yet.
    to_changes: Vec<KeyAnswer>,
}

fn page(cx: &mut TestAppContext) -> (Shown<'_>, Said, Entity<SettingsView>) {
    let mut app = Shown::new(cx);
    let engine = app.has_engine();
    for (id, _) in crate::settings::agents() {
        (engine.borrow_mut().agents).insert(agent(id), status(true, true));
    }
    let said = Rc::new(RefCell::new(Answers {
        engine,
        ..Answers::default()
    }));
    let answers = said.clone();
    app.store.update(app.cx, |store, _| {
        let others = store.stand_in.take().unwrap();
        store.stand_in = Some(Rc::new(move |body| {
            let mut say = answers.borrow_mut();
            let answer = match body {
                Request::AgentAccounts { harness } => {
                    let accounts = say.accounts.get(harness.as_str()).cloned();
                    let no = ErrorBody::new(loft_protocol::ErrorCode::Harness, "");
                    accounts
                        .map(|accounts| Response::AgentAccounts { accounts })
                        .ok_or(no)
                }
                Request::ServiceKeys => Ok(Response::ServiceKeys {
                    keys: say.keys.clone(),
                }),
                Request::ChangeKeys { .. } if !say.to_changes.is_empty() => {
                    let answer = say.to_changes.remove(0);
                    if let KeyAnswer::Done { keys } = &answer {
                        say.keys = keys.clone();
                    }
                    Ok(Response::KeysChanged { answer })
                }
                _ => return others(body),
            };
            say.engine.borrow_mut().asked.push(body.clone());
            answer
        }));
    });
    let usual = NONE.map(|(id, _)| (id, READY));
    let engine = said.borrow().engine.clone();
    app.finds(&engine, usual);
    let view = app.settings(Section::Agents);
    // (All of the page is in sight.)
    app.cx
        .simulate_resize(gpui::size(gpui::px(1000.), gpui::px(1600.)));
    app.draws();
    (app, said, view)
}

impl Shown<'_> {
    /// Opens a menu and takes its entry number `at`.
    pub(super) fn picks_at(&mut self, menu: &'static str, at: usize) {
        self.clicks(menu);
        // (A long menu opens under the pointer, which picks an entry too.)
        let corner = gpui::point(gpui::px(1.), gpui::px(1.));
        (self.cx).simulate_mouse_move(corner, None, gpui::Modifiers::default());
        for _ in 0..=at {
            self.cx.simulate_keystrokes("down");
        }
        self.cx.simulate_keystrokes("enter");
        self.draws();
    }

    fn step_of(&mut self, id: &str, step: Option<AgentStep>) {
        let harness = agent(id);
        let all = step.map(|step| AgentSetup { harness, step });
        self.store.update(self.cx, |store, cx| {
            store.on_agent_setups(AGENTS, all.into_iter().collect(), cx)
        });
        self.draws();
    }
}

/// Its button, its menu and the row itself all lead to what this agent has.
#[gpui::test]
fn an_agent_s_plugins_are_a_press_away(cx: &mut TestAppContext) {
    let (mut app, _said, view) = page(cx);
    let is_there = |app: &mut Shown, id: &str| {
        let store = app.store.clone();
        let of = app.cx.update(|_, cx| {
            let board = crate::agent_plugins::of(&store, cx);
            board.read(cx).agent.clone()
        });
        let at = view.read_with(app.cx, |view, _| view.section);
        assert_eq!((at, of), (Section::Plugins, agent(id)));
        app.clicks("settings section AI Agents");
    };
    app.clicks("agent-plugins-codex");
    is_there(&mut app, "codex");
    app.picks_at("agent-more-claude", 2);
    is_there(&mut app, "claude");
    app.clicks("Codex: ✓ Ready · your ChatGPT sign-in");
    is_there(&mut app, "codex");
}

/// What was asked of the engine about agents, accounts and keys since.
fn asked_of(said: &Said) -> Vec<Request> {
    let engine = said.borrow().engine.clone();
    let all = std::mem::take(&mut engine.borrow_mut().asked);
    let of_ours = |body: &Request| {
        matches!(
            body,
            Request::SetUpAgent { .. }
                | Request::AgentAccounts { .. }
                | Request::ServiceKeys
                | Request::ChangeKeys { .. }
        )
    };
    all.into_iter().filter(of_ours).collect()
}

fn changed(said: &Said) -> Vec<KeyChange> {
    let all = asked_of(said).into_iter();
    all.filter_map(|body| match body {
        Request::ChangeKeys { change } => Some(change),
        _ => None,
    })
    .collect()
}

fn account(id: &str, label: Option<&str>, state: AccountState) -> AgentAccount {
    AgentAccount {
        id: id.into(),
        name: match id {
            "chatgpt" => "ChatGPT plan".into(),
            _ => "GitHub Copilot".into(),
        },
        label: label.map(Into::into),
        state,
    }
}

fn anthropic(check: KeyCheck) -> ServiceKey {
    ServiceKey {
        service: KeyService::Anthropic,
        agent: None,
        server: None,
        shown: "sk-ant-…a1b2".into(),
        is_connected: false,
        has_key: false,
        check,
    }
}

fn has(kept: Vec<ServiceKey>) -> KeyAnswer {
    let found = vec![LocalServer::Ollama];
    KeyAnswer::Done {
        keys: ServiceKeys { kept, found },
    }
}

#[gpui::test]
fn every_agent_says_how_it_stands(cx: &mut TestAppContext) {
    let (mut app, said, _view) = page(cx);
    for words in [
        "Claude Code: ✓ Ready · your Claude plan",
        "Codex: ✓ Ready · your ChatGPT sign-in",
        "Antigravity: ✓ Ready · your Google account",
        "GitHub Copilot: ✓ Ready · your GitHub account",
        "OpenCode: ✓ Ready",
        "ChatGPT plan: Couldn\u{2019}t check your plan",
        "Kiro: ✓ Ready",
    ] {
        assert!(app.sees(words), "{words}");
    }
    let engine = said.borrow().engine.clone();
    let change = |app: &mut Shown, id: &str, change: &dyn Fn(&mut HarnessStatus)| {
        change(engine.borrow_mut().agents.get_mut(&agent(id)).unwrap());
        app.store
            .update(app.cx, |store, cx| store.probe_harness(agent(id), cx));
        app.draws();
    };
    change(&mut app, "claude", &|it| {
        it.auth.as_mut().unwrap().signed_in = false
    });
    assert!(app.sees("Claude Code: Signed out") && app.sees("agent-sign-in-claude"));
    change(&mut app, "claude", &|it| {
        it.error = Some("no such library".into())
    });
    assert!(app.sees("Claude Code: It doesn\u{2019}t start: no such library."));
    change(&mut app, "copilot", &|it| it.installed = false);
    let missing = format!(
        "GitHub Copilot: Not on {} yet",
        crate::settings::agent_row::HERE
    );
    assert!(app.sees(missing.leak()) && app.sees("agent-set-up-copilot"));
    change(&mut app, "copilot", &|it| it.can_be_set_up = false);
    assert!(app.sees("GitHub Copilot: Install it, then press Check again"));
    assert!(!app.sees("agent-set-up-copilot"));
    // One that few have is out of the way until it is there.
    change(&mut app, "kiro", &|it| it.installed = false);
    assert!(!app.sees("agent-more-kiro"));
    app.clicks("agents-more");
    app.waits(400);
    assert!(app.sees("agent-more-kiro"));
}

#[gpui::test]
fn codex_is_signed_out_of_after_a_yes(cx: &mut TestAppContext) {
    let (mut app, said, _view) = page(cx);
    let mine = account("chatgpt", Some("me"), AccountState::SignedIn);
    said.borrow_mut()
        .accounts
        .insert("codex".into(), vec![mine]);
    app.clicks("agents-check");
    assert!(app.sees("ChatGPT plan: Signed in as me"));
    asked_of(&said);
    app.clicks("agent-account-0-codex");
    assert_eq!(asked_of(&said), [], "it is asked about first");
    app.waits(400);
    app.clicks("agent-asks-no");
    assert!(!app.sees("agent-asks-yes"));
    app.clicks("agent-account-0-codex");
    app.waits(400);
    app.clicks("agent-asks-yes");
    let account = Some("chatgpt".to_owned());
    assert_eq!(asked_of(&said), [codex(AgentAction::SignOut { account })]);
    assert!(!app.sees("agent-asks-yes"));
    app.step_of("codex", Some(AgentStep::SigningOut));
    assert!(app.sees("ChatGPT plan: Signing out…"));

    // It is over: who is signed in now is asked at once.
    let nobody = self::account("chatgpt", None, AccountState::SignedOut);
    said.borrow_mut()
        .accounts
        .insert("codex".into(), vec![nobody]);
    let engine = said.borrow().engine.clone();
    (engine.borrow_mut().agents).insert(agent("codex"), status(true, false));
    app.step_of("codex", None);
    assert!(app.sees("ChatGPT plan: Not signed in") && app.sees("Codex: Signed out"));
    assert!(!app.sees("agent-sign-in-codex"), "its line has the button");
    asked_of(&said);
    app.clicks("agent-account-0-codex");
    let from_elsewhere = false;
    let sign_in = codex(AgentAction::SignIn { from_elsewhere });
    assert_eq!(asked_of(&said), [sign_in]);
    app.step_of("codex", Some(signing_in("https://example.com/", false)));
    assert!(app.sees("ChatGPT plan: Waiting for the browser…"));
}

fn signing_in(page: &str, takes_code: bool) -> AgentStep {
    AgentStep::SigningIn {
        page: Some(page.into()),
        code: None,
        takes_code,
    }
}

#[gpui::test]
fn an_account_is_added_to_opencode_and_leaves_alone(cx: &mut TestAppContext) {
    let (mut app, said, _view) = page(cx);
    app.clicks("agent-sign-in-opencode");
    let of = |action| Request::SetUpAgent {
        harness: agent("opencode"),
        action,
    };
    let from_elsewhere = false;
    let is_first = |body: &Request| *body == of(AgentAction::SignIn { from_elsewhere });
    assert!(asked_of(&said).iter().any(is_first));
    let way = |id: &str, is_done| SignInWay {
        id: id.into(),
        label: id.into(),
        is_done,
        is_first: id == "own",
    };
    let ways = vec![way("own", false), way("copilot", true)];
    app.step_of("opencode", Some(AgentStep::Choosing { ways }));
    app.waits(400);
    app.clicks("agent-way-1-opencode");
    let way = "copilot".to_owned();
    assert_eq!(asked_of(&said), [of(AgentAction::Pick { way })]);

    // Its service opens no page: this window does, and once.
    app.step_of(
        "opencode",
        Some(AgentStep::SigningIn {
            page: None,
            code: None,
            takes_code: false,
        }),
    );
    assert_eq!(app.cx.opened_url(), None);
    app.step_of(
        "opencode",
        Some(signing_in("https://example.com/one", true)),
    );
    assert_eq!(
        app.cx.opened_url().as_deref(),
        Some("https://example.com/one")
    );
    app.waits(400);
    assert!(
        app.sees("agent-code-opencode"),
        "what the page shows goes there"
    );

    let (work, home) = (
        account("work", Some("work"), AccountState::SignedIn),
        account("home", None, AccountState::Ended),
    );
    let both = vec![work, home];
    said.borrow_mut().accounts.insert("opencode".into(), both);
    app.step_of("opencode", None);
    for words in [
        "OpenCode: ✓ Ready · 1 account",
        "GitHub Copilot: work",
        "GitHub Copilot: Sign-in ended",
    ] {
        assert!(app.sees(words), "{words}");
    }
    asked_of(&said);
    app.clicks("agent-account-1-opencode");
    app.waits(400);
    app.clicks("agent-asks-yes");
    let account = Some("home".to_owned());
    assert_eq!(asked_of(&said), [of(AgentAction::SignOut { account })]);
    app.step_of("opencode", Some(AgentStep::SigningOut));
    assert!(app.sees("GitHub Copilot: Signing out…") && app.sees("GitHub Copilot: work"));
}

/// Another window's sign-in opens nothing here.
#[gpui::test]
fn a_page_opens_only_where_it_was_asked_for(cx: &mut TestAppContext) {
    let (mut app, _said, _view) = page(cx);
    app.step_of("opencode", Some(signing_in("https://example.com/", false)));
    assert_eq!(app.cx.opened_url(), None);
}

#[gpui::test]
fn the_menu_of_an_agent_does_the_rest(cx: &mut TestAppContext) {
    let (mut app, said, view) = page(cx);
    asked_of(&said);
    // Sign In Again…, Use an API Key…, Plugins & Skills…, More Settings…, Check Again, Turn Off, Sign Out…, Remove….
    let menu = "agent-more-claude";
    let of = |action| Request::SetUpAgent {
        harness: agent("claude"),
        action,
    };
    app.picks_at(menu, 6);
    app.waits(400);
    app.clicks("agent-asks-yes");
    let account = None;
    assert_eq!(asked_of(&said), [of(AgentAction::SignOut { account })]);
    app.picks_at(menu, 7);
    app.waits(400);
    app.clicks("agent-asks-yes");
    assert_eq!(asked_of(&said), [of(AgentAction::Remove)]);

    app.picks_at(menu, 5);
    assert!(app.sees("Claude Code: Off"));
    // (One that is off has no plugins to show.)
    app.picks_at(menu, 4);
    assert!(app.sees("Claude Code: ✓ Ready · your Claude plan"));

    app.picks_at(menu, 3);
    assert!(app.sees("settings page back") && !app.sees("agents-check"));
    app.clicks("settings page back");
    assert!(app.sees("agents-check"));
    drop(view);
}

#[gpui::test]
fn a_key_is_checked_then_kept_and_never_stays_in_the_window(cx: &mut TestAppContext) {
    let (mut app, said, _view) = page(cx);
    changed(&said);
    app.picks_at("keys-add", KEYS + 1);
    app.waits(400);
    said.borrow_mut().to_changes = vec![
        KeyAnswer::Not {
            why: "Aere couldn't reach Anthropic.".into(),
            may_anyway: true,
        },
        has(vec![anthropic(KeyCheck::Works)]),
    ];
    // (The field has the keys.)
    app.cx.simulate_input(" sk-ant-made-up ");
    app.cx.simulate_keystrokes("enter");
    app.draws();
    let adds = |anyway| KeyChange::Key {
        service: KeyService::Anthropic,
        agent: None,
        key: SecretString::new("sk-ant-made-up"),
        anyway,
    };
    assert_eq!(changed(&said), [adds(false)]);
    assert!(app.sees("keys-problem"));
    app.clicks("keys-anyway");
    assert_eq!(changed(&said), [adds(true)]);
    assert!(!app.sees("keys-card"));
    assert!(app.sees("Anthropic sk-ant-…a1b2: ✓ Works"));

    // Changing it begins with an empty field.
    app.picks_at("keys-menu-Anthropic", 0);
    app.waits(400);
    app.clicks("keys-add-it");
    let key = SecretString::new("");
    let service = KeyService::Anthropic;
    let anyway = false;
    let nothing = KeyChange::Key {
        service,
        agent: None,
        key,
        anyway,
    };
    assert_eq!(changed(&said), [nothing]);
}

#[gpui::test]
fn a_card_that_is_closed_calls_its_check_off(cx: &mut TestAppContext) {
    let (mut app, said, view) = page(cx);
    changed(&said);
    let works = vec![anthropic(KeyCheck::Works)];
    let closes = |app: &mut Shown<'_>, engine_has: Vec<ServiceKey>| {
        app.picks_at("keys-add", KEYS + 1);
        app.waits(400);
        app.cx.simulate_input("sk-ant-made-up");
        said.borrow_mut().to_changes = vec![has(works.clone())];
        crate::items::built::is_on_its_way();
        app.clicks("keys-add-it");
        crate::items::built::but_no_more();
        assert_eq!(changed(&said).len(), 1);
        said.borrow_mut().keys.kept = engine_has;
        app.cx.simulate_keystrokes("escape");
        app.draws();
        assert!(!app.sees("keys-card"));
        assert_eq!(changed(&said), [KeyChange::Cancel { agent: None }]);
        crate::items::built::arrives();
        app.draws();
    };
    closes(&mut app, Vec::new());
    assert!(!app.sees("keys-menu-Anthropic"), "that answer is over");
    // It came too late: the key was kept, and the page says so.
    closes(&mut app, works.clone());
    assert!(app.sees("keys-menu-Anthropic"));

    // And so does another page of Settings.
    app.picks_at("keys-add", KEYS + 1);
    app.waits(400);
    crate::items::built::is_on_its_way();
    app.clicks("keys-add-it");
    crate::items::built::but_no_more();
    changed(&said);
    view.update(app.cx, |view, cx| {
        view.section = Section::Appearance;
        cx.notify();
    });
    app.draws();
    assert_eq!(changed(&said), [KeyChange::Cancel { agent: None }]);
}

#[gpui::test]
fn openrouter_is_connected_in_the_browser(cx: &mut TestAppContext) {
    let (mut app, said, _view) = page(cx);
    changed(&said);
    app.picks_at("keys-add", KEYS);
    app.waits(400);
    let kept = ServiceKey {
        service: KeyService::OpenRouter,
        is_connected: true,
        ..anthropic(KeyCheck::Works)
    };
    let page = "https://openrouter.ai/auth?made=up".to_owned();
    let opens = KeyAnswer::Page { page: page.clone() };
    said.borrow_mut().to_changes = vec![opens, has(vec![kept])];
    app.clicks("keys-add-it");
    let all = [KeyChange::Connect, KeyChange::Connected];
    assert_eq!(changed(&said), all);
    // Every account of a Linux computer can read what a browser is started with: there it is a page that leads to this one.
    let opened = app.cx.opened_url().unwrap();
    match cfg!(target_os = "linux") {
        true => assert!(opened.starts_with("file://") && !opened.contains("made=up")),
        false => assert_eq!(opened, page),
    }
    assert!(app.sees("OpenRouter Connected: ✓ Works") && !app.sees("keys-card"));
}

#[gpui::test]
fn a_key_goes_only_after_a_yes(cx: &mut TestAppContext) {
    let (mut app, said, _view) = page(cx);
    said.borrow_mut().keys.kept = vec![anthropic(KeyCheck::Refused)];
    app.clicks("agents-check");
    assert!(app.sees("Anthropic sk-ant-…a1b2: Key was refused"));
    assert!(app.sees("OpenCode: ✓ Ready"));
    changed(&said);
    app.picks_at("keys-menu-Anthropic", 2);
    app.waits(400);
    assert_eq!(changed(&said), []);
    said.borrow_mut().to_changes = vec![has(vec![])];
    app.clicks("keys-asks-yes");
    let service = KeyService::Anthropic;
    let agent = None;
    assert_eq!(changed(&said), [KeyChange::Remove { service, agent }]);
    assert!(!app.sees("Anthropic sk-ant-…a1b2: Key was refused"));
}

fn own(id: &str, service: KeyService, shown: &str) -> ServiceKey {
    ServiceKey {
        service,
        agent: Some(agent(id)),
        shown: shown.into(),
        ..anthropic(KeyCheck::Works)
    }
}

/// An agent that nobody is signed in to is used with a key, from its own row.
#[gpui::test]
fn an_agent_is_signed_in_with_a_key(cx: &mut TestAppContext) {
    let (mut app, said, _view) = page(cx);
    let engine = said.borrow().engine.clone();
    (engine.borrow_mut().agents).insert(agent("claude"), status(true, false));
    app.clicks("agents-check");
    assert!(app.sees("Claude Code: Signed out") && app.sees("agent-sign-in-claude"));
    app.clicks("agent-own-key-claude");
    app.waits(400);
    assert!(app.sees("keys-card") && !app.sees("agent-own-key-claude"));
    changed(&said);
    // Closed, nothing came of it.
    app.cx.simulate_keystrokes("escape");
    app.draws();
    assert!(!app.sees("keys-card") && app.sees("agent-own-key-claude"));
    assert_eq!(changed(&said), []);

    app.clicks("agent-own-key-claude");
    app.waits(400);
    app.cx.simulate_input("sk-ant-made-up");
    let kept = own("claude", KeyService::Anthropic, "sk-ant-…a1b2");
    said.borrow_mut().to_changes = vec![has(vec![kept, anthropic(KeyCheck::Works)])];
    (engine.borrow_mut().agents).insert(agent("claude"), status(true, true));
    app.cx.simulate_keystrokes("enter");
    app.draws();
    let adds = KeyChange::Key {
        service: KeyService::Anthropic,
        agent: Some(agent("claude")),
        key: SecretString::new("sk-ant-made-up"),
        anyway: false,
    };
    assert_eq!(changed(&said), [adds]);
    assert!(!app.sees("keys-card"));
    assert!(
        app.sees("Claude Code: ✓ Ready · your API key"),
        "asked anew"
    );
    // OpenCode's for the same service is another row, and not counted as the agent's.
    assert!(app.sees("Claude Code, Anthropic sk-ant-…a1b2: ✓ Works"));
    assert!(app.sees("Anthropic sk-ant-…a1b2: ✓ Works"));

    // Its menu: Sign In…, Plugins & Skills…, More Settings…, Check Again, Turn Off, Remove…. (The key signs it in: nothing to sign out of.)
    app.picks_at("agent-more-claude", 5);
    app.waits(400);
    app.clicks("agent-asks-yes");
    let action = AgentAction::Remove;
    let harness = agent("claude");
    assert_eq!(asked_of(&said), [Request::SetUpAgent { harness, action }]);
    app.step_of("claude", Some(signing_in("https://example.com/", false)));
    assert!(
        app.sees("agent-leaves-key-claude"),
        "that takes the key away"
    );
    // The person did it in this very window: nothing else makes the page look again.
    said.borrow_mut().keys.kept = vec![anthropic(KeyCheck::Works)];
    app.step_of("claude", None);
    app.draws();
    assert!(!app.sees("Claude Code, Anthropic sk-ant-…a1b2: ✓ Works"));
    assert!(app.sees("Claude Code: ✓ Ready · your Claude plan"));
}

/// Called off while Codex takes it, it may have it all the same: its account says so then.
#[gpui::test]
fn after_a_key_was_called_off_the_agent_is_asked(cx: &mut TestAppContext) {
    let (mut app, said, _view) = page(cx);
    let is = |state| vec![account("chatgpt", None, state)];
    let says = |state| (said.borrow_mut().accounts).insert("codex".into(), is(state));
    says(AccountState::SignedOut);
    app.clicks("agents-check");
    app.clicks("agent-own-key-codex");
    app.waits(400);
    app.cx.simulate_input("sk-made-up");
    changed(&said);
    crate::items::built::is_on_its_way();
    app.cx.simulate_keystrokes("enter");
    app.draws();
    crate::items::built::but_no_more();
    says(AccountState::Key);
    app.cx.simulate_keystrokes("escape");
    app.draws();
    let agent = Some(agent("codex"));
    assert_eq!(changed(&said).last(), Some(&KeyChange::Cancel { agent }));
    crate::items::built::arrives();
    app.draws();
    assert!(app.sees("Codex, OpenAI Kept by Codex: —"));
}

/// Codex has its key itself: its account says that there is one.
#[gpui::test]
fn codex_s_key_is_a_row_too(cx: &mut TestAppContext) {
    let (mut app, said, _view) = page(cx);
    let is = |state| vec![account("chatgpt", None, state)];
    let says = |state| (said.borrow_mut().accounts).insert("codex".into(), is(state));
    says(AccountState::SignedIn);
    said.borrow_mut().keys.kept = vec![
        own("antigravity", KeyService::Gemini, "AIza…c3d4"),
        anthropic(KeyCheck::Works),
    ];
    app.clicks("agents-check");
    assert!(app.sees("Antigravity: ✓ Ready · your API key"));
    assert!(app.sees("OpenCode: ✓ Ready"));
    changed(&said);
    // Claude Code and Codex are left to pick from.
    app.picks_at("keys-add", 1);
    app.waits(400);
    app.cx.simulate_input("sk-made-up");
    says(AccountState::Key);
    let kept = said.borrow().keys.kept.clone();
    said.borrow_mut().to_changes = vec![has(kept.clone())];
    app.cx.simulate_keystrokes("enter");
    app.draws();
    let of = |key: &str| KeyChange::Key {
        service: KeyService::OpenAi,
        agent: Some(agent("codex")),
        key: SecretString::new(key),
        anyway: false,
    };
    assert_eq!(changed(&said), [of("sk-made-up")]);
    assert!(app.sees("Codex, OpenAI Kept by Codex: —"));
    assert!(app.sees("Codex: ✓ Ready · your API key"));
    assert!(app.sees("ChatGPT plan: Codex uses an API key"));

    // It can't be checked again: Change key…, Remove….
    app.picks_at("keys-menu-codex", 1);
    app.waits(400);
    assert_eq!(changed(&said), [], "it is asked about first");
    says(AccountState::SignedOut);
    said.borrow_mut().to_changes = vec![has(kept)];
    app.clicks("keys-asks-yes");
    let (service, agent) = (KeyService::OpenAi, Some(agent("codex")));
    assert_eq!(changed(&said), [KeyChange::Remove { service, agent }]);
    assert!(!app.sees("keys-menu-codex") && app.sees("keys-menu-antigravity"));
    assert!(app.sees("ChatGPT plan: Not signed in") && app.sees("agent-own-key-codex"));

    // A yes takes only the agent's own.
    said.borrow_mut().to_changes = vec![has(vec![anthropic(KeyCheck::Works)])];
    app.picks_at("keys-menu-antigravity", 2);
    app.waits(400);
    app.clicks("keys-asks-yes");
    let (service, agent) = (KeyService::Gemini, Some(self::agent("antigravity")));
    assert_eq!(changed(&said), [KeyChange::Remove { service, agent }]);
    assert!(app.sees("Antigravity: ✓ Ready · your Google account"));
}

#[gpui::test]
fn a_server_found_here_comes_with_its_address(cx: &mut TestAppContext) {
    let (mut app, said, _view) = page(cx);
    said.borrow_mut().keys.found = vec![LocalServer::Ollama];
    app.clicks("agents-check");
    changed(&said);
    app.picks_at("keys-add", KEYS + 4);
    app.waits(400);
    app.clicks("keys-add-it");
    let change = |server, address: &str, key: Option<&str>| KeyChange::Address {
        server,
        address: address.into(),
        key: key.map(SecretString::new),
        anyway: false,
    };
    let ollama = change(LocalServer::Ollama, "http://127.0.0.1:11434", None);
    assert_eq!(changed(&said), [ollama]);
    // (The engine still looks at that one.)
    app.clicks("keys-cancel");
    assert_eq!(changed(&said), [KeyChange::Cancel { agent: None }]);
    app.picks_at("keys-add", KEYS + 5);
    app.waits(400);
    app.cx.simulate_input("https://models.example/v1");
    app.clicks("keys-add-it");
    let other = change(LocalServer::Other, "https://models.example/v1", None);
    assert_eq!(changed(&said), [other]);
}

#[gpui::test]
fn new_chats_start_in_a_mode_of_their_agent(cx: &mut TestAppContext) {
    use loft_protocol::{ModeInfo, PermissionMode::*};
    let (mut app, _said, _view) = page(cx);
    app.cx.simulate_resize(size(px(1200.), px(2400.)));
    // Nobody has said yet which modes it has.
    assert!(app.sees("New Codex chats start in: Auto"));
    let mode = |name: &str, level| ModeInfo {
        id: Some(name.to_lowercase()),
        name: name.into(),
        level: Some(level),
        ..Default::default()
    };
    let modes = vec![
        mode("Read only", ReadOnly),
        mode("Ask for approval", AcceptEdits),
        mode("By itself", Auto),
    ];
    app.store.update(app.cx, |store, cx| {
        store.modes.insert(agent("codex"), modes);
        cx.notify();
    });
    app.draws();
    assert!(app.sees("New Codex chats start in: By itself"));
    assert!(!app.sees("New Claude Code chats start in: Auto"));
    let paths = app
        .store
        .read_with(app.cx, |store, _| store.paths().clone());
    let set = || {
        let config = crate::host::load_config(&paths).unwrap();
        let of = |it: &loft_config::HarnessConfig| it.default_permission_mode.clone();
        let claude = of(&config.harness.claude);
        (of(&config.harness.codex), claude, config.threads.start_in)
    };
    app.picks_at("agents-start-in-codex", 0);
    assert!(app.sees("New Codex chats start in: Read only"));
    let codex = Some("read-only".to_owned());
    assert_eq!(set(), (codex, None, "auto".into()), "for Codex alone");
    // Last what the agent does by itself.
    app.picks_at("agents-start-in-codex", 3);
    let own = "New Codex chats start in: The agent\u{2019}s own default";
    assert!(app.sees(own));
    assert_eq!(set().0.as_deref(), Some("harness-default"));

    app.clicks("agents-answer-others");
    let answers = || {
        let config = crate::host::load_config(&paths).unwrap();
        config.projects.answer_others
    };
    assert!(answers());
    app.clicks("agents-answer-others");
    assert!(!answers());
    // That they said no stays there: the engine doesn't tell them of the switch then.
    let kept = std::fs::read_to_string(paths.config_file()).unwrap();
    assert!(kept.contains("answer_others = false"), "{kept}");
}
