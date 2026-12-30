// Changed for Aere Agents: new here.
//! Settings ▸ Agents, as the person goes through it: the agents and their accounts, their own keys, and how chats start.

use super::*;
use loft_protocol::{
    AccountState, AgentAccount, KeyAnswer, KeyChange, KeyCheck, KeyService, LocalServer,
    ServiceKey, ServiceKeys, SignInWay,
};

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
    app.draws();
    (app, said, view)
}

impl Shown<'_> {
    /// Opens a menu and takes its entry number `at`.
    fn picks_at(&mut self, menu: &'static str, at: usize) {
        self.clicks(menu);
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
    // Sign In Again…, More Settings…, Check Again, Turn Off, Sign Out…, Remove….
    let menu = "agent-more-claude";
    let of = |action| Request::SetUpAgent {
        harness: agent("claude"),
        action,
    };
    app.picks_at(menu, 4);
    app.waits(400);
    app.clicks("agent-asks-yes");
    let account = None;
    assert_eq!(asked_of(&said), [of(AgentAction::SignOut { account })]);
    app.picks_at(menu, 5);
    app.waits(400);
    app.clicks("agent-asks-yes");
    assert_eq!(asked_of(&said), [of(AgentAction::Remove)]);

    app.picks_at(menu, 3);
    assert!(app.sees("Claude Code: Off"));
    app.picks_at(menu, 3);
    assert!(app.sees("Claude Code: ✓ Ready · your Claude plan"));

    app.picks_at(menu, 1);
    assert!(app.sees("agent-back") && !app.sees("agents-check"));
    app.clicks("agent-back");
    assert!(app.sees("agents-check"));
    drop(view);
}

#[gpui::test]
fn a_key_is_checked_then_kept_and_never_stays_in_the_window(cx: &mut TestAppContext) {
    let (mut app, said, _view) = page(cx);
    changed(&said);
    app.picks_at("keys-add", 1);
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
        app.picks_at("keys-add", 1);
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
        assert_eq!(changed(&said), [KeyChange::Cancel]);
        crate::items::built::arrives();
        app.draws();
    };
    closes(&mut app, Vec::new());
    assert!(!app.sees("keys-menu-Anthropic"), "that answer is over");
    // It came too late: the key was kept, and the page says so.
    closes(&mut app, works.clone());
    assert!(app.sees("keys-menu-Anthropic"));

    // And so does another page of Settings.
    app.picks_at("keys-add", 1);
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
    assert_eq!(changed(&said), [KeyChange::Cancel]);
}

#[gpui::test]
fn openrouter_is_connected_in_the_browser(cx: &mut TestAppContext) {
    let (mut app, said, _view) = page(cx);
    changed(&said);
    app.picks_at("keys-add", 0);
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
    assert_eq!(changed(&said), [KeyChange::Remove { service }]);
    assert!(!app.sees("Anthropic sk-ant-…a1b2: Key was refused"));
}

#[gpui::test]
fn a_server_found_here_comes_with_its_address(cx: &mut TestAppContext) {
    let (mut app, said, _view) = page(cx);
    said.borrow_mut().keys.found = vec![LocalServer::Ollama];
    app.clicks("agents-check");
    changed(&said);
    app.picks_at("keys-add", 4);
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
    assert_eq!(changed(&said), [KeyChange::Cancel]);
    app.picks_at("keys-add", 5);
    app.waits(400);
    app.cx.simulate_input("https://models.example/v1");
    app.clicks("keys-add-it");
    let other = change(LocalServer::Other, "https://models.example/v1", None);
    assert_eq!(changed(&said), [other]);
}

#[gpui::test]
fn chats_start_the_same_way_with_every_agent(cx: &mut TestAppContext) {
    let (mut app, _said, _view) = page(cx);
    assert!(app.sees("New chats start in: Auto"));
    let paths = app
        .store
        .read_with(app.cx, |store, _| store.paths().clone());
    let key = ["harness", "codex", "default_permission_mode"];
    let value = loft_config::SettingValue::Str("read-only".into());
    crate::host::write_setting(&paths, &key, value).unwrap();
    let _view = app.settings(Section::Agents);
    assert!(app.sees("New chats start in: Different for each agent"));
    // (Its row is far down.)
    app.cx.simulate_resize(size(px(1200.), px(1000.)));
    app.draws();
    app.picks_at("agents-start-in", 1);
    assert!(app.sees("New chats start in: Accept edits"));
    let config = crate::host::load_config(&paths).unwrap();
    assert_eq!(config.threads.start_in, "accept-edits");
    assert_eq!(config.harness.codex.default_permission_mode, None);

    app.clicks("agents-answer-others");
    let answers = || {
        let config = crate::host::load_config(&paths).unwrap();
        config.projects.answer_others
    };
    assert!(answers());
    app.clicks("agents-answer-others");
    assert!(!answers());
}
