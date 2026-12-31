//! A key in the place of an agent's account: each takes its own its own way, and no other has it.

// Some of what is here is only for the tests with stand-in programs, which are shell scripts.
#![cfg_attr(not(unix), allow(dead_code, unused_imports))]

use super::given::{Engine, engine_with};
use super::*;
use crate::device_settings::DeviceKey;
use loft_protocol::{AccountState, AgentAction, HarnessStatus, Request};

const GEMINI: &str = "AIza-made-up-for-a-test-0003";
const OPENAI: &str = "sk-proj-made-up-for-a-test-0004";

fn agent(id: &str) -> HarnessId {
    HarnessId(id.into())
}

fn puts(id: &str, service: KeyService, text: &str, anyway: bool) -> KeyChange {
    KeyChange::Key {
        service,
        agent: Some(agent(id)),
        key: key(text),
        anyway,
    }
}

fn removes(id: &str, service: KeyService) -> KeyChange {
    KeyChange::Remove {
        service,
        agent: Some(agent(id)),
    }
}

const AGENTS: [&str; 4] = [
    HarnessId::CLAUDE,
    HarnessId::CODEX,
    HarnessId::ANTIGRAVITY,
    HarnessId::OPENCODE,
];

impl Engine {
    fn kept(&self) -> String {
        let home = loft_config::Paths::new(self.dir.path().join("home"));
        std::fs::read_to_string(home.private_dir().join("keys.json")).unwrap_or_default()
    }

    async fn status(&self, id: &str) -> HarnessStatus {
        let harness = agent(id);
        match self.core.handle(Request::ProbeHarness { harness }).await {
            Ok(Response::HarnessStatus { status }) => status,
            other => panic!("{other:?}"),
        }
    }

    /// Everything that the last start of each agent was given and that is a key.
    async fn starts(&self) -> Vec<Vec<(String, String)>> {
        let mut all = Vec::new();
        for one in &self.agents {
            let chat = self.chat(one).await;
            self.says(&chat, "hello").await;
            self.answered(&chat, 1).await;
            let env = lock(&one.1).last().cloned().unwrap();
            let mut keys: Vec<_> = env
                .into_iter()
                .filter(|(_, value)| value.contains("made-up"))
                .collect();
            keys.sort();
            all.push(keys);
        }
        all
    }
}

fn is(name: &str, value: &str) -> Vec<(String, String)> {
    vec![(name.into(), value.into())]
}

#[tokio::test]
async fn each_agent_gets_only_its_own_key_the_way_it_takes_it() {
    let engine = engine_with(&AGENTS, &[]);
    engine.services.say(200, "{}");
    let claude = puts(HarnessId::CLAUDE, KeyService::Anthropic, ANTHROPIC, false);
    let said = engine.changes(claude).await;
    assert!(said.contains(r#""agent":"claude""#), "{said}");
    assert!(
        said.contains("sk-ant-…0001") && !said.contains(ANTHROPIC),
        "{said}"
    );
    let asked = engine.services.asked();
    assert_eq!(asked[0].0, "GET https://api.anthropic.com/v1/models");
    engine.services.say(200, "{}");
    let antigravity = puts(HarnessId::ANTIGRAVITY, KeyService::Gemini, GEMINI, false);
    let said = engine.changes(antigravity).await;
    assert!(said.contains("…0003") && !said.contains(GEMINI), "{said}");
    let asked = engine.services.asked();
    assert!(asked[0].0.contains("generativelanguage.googleapis.com"));

    let none = Vec::new;
    assert_eq!(
        engine.starts().await,
        [
            is("ANTHROPIC_API_KEY", ANTHROPIC),
            none(),
            is(loft_harness::SIGN_IN_KEY, GEMINI),
            none(),
        ]
    );
    // They are there after a restart, beside OpenCode's for the same service.
    let again = Keys::new(Some(engine.dir.path().join("home/private/keys.json")), None);
    let agents: Vec<_> = again.shown().into_iter().map(|row| row.agent).collect();
    let (antigravity, claude) = (HarnessId::ANTIGRAVITY, HarnessId::CLAUDE);
    assert_eq!(agents, [Some(agent(antigravity)), Some(agent(claude))]);
    let services = again.shown().into_iter().map(|row| row.service);
    assert!(services.eq([KeyService::Gemini, KeyService::Anthropic]));

    engine.changes(removes(claude, KeyService::Anthropic)).await;
    assert!(!engine.kept().contains(ANTHROPIC));
    assert_eq!(engine.starts().await[0], none());
}

/// The same service twice: one that OpenCode has, one that Claude Code is
/// signed in with.
#[tokio::test]
async fn an_agents_key_and_opencodes_are_two() {
    let engine = engine_with(&AGENTS, &[]);
    engine.services.say(200, "{}");
    let other = "sk-ant-api03-made-up-for-a-test-0009";
    let opencodes = KeyChange::Key {
        service: KeyService::Anthropic,
        agent: None,
        key: key(other),
        anyway: false,
    };
    engine.changes(opencodes).await;
    engine.services.say(200, "{}");
    let claude = puts(HarnessId::CLAUDE, KeyService::Anthropic, ANTHROPIC, false);
    engine.changes(claude).await;
    let starts = engine.starts().await;
    assert_eq!(starts[0], is("ANTHROPIC_API_KEY", ANTHROPIC));
    assert_eq!(starts[3], is("ANTHROPIC_API_KEY", other));
    let gone = KeyChange::Remove {
        service: KeyService::Anthropic,
        agent: None,
    };
    engine.changes(gone).await;
    assert!(engine.kept().contains(ANTHROPIC) && !engine.kept().contains(other));
}

/// What the person's shell says comes first, as in a terminal.
#[test]
fn claude_code_keeps_to_the_persons_own_environment() {
    let keys = Keys::new(None, None);
    let one = Kept {
        key: Some(key(ANTHROPIC)),
        ..Kept::default()
    };
    let slot = Slot::of(&agent(HarnessId::CLAUDE)).unwrap();
    keys.keep(keys.begin(slot.whose()), slot, one).unwrap();
    let gets = |has: &[(&str, &str)]| keys.of_agent(&agent(HarnessId::CLAUDE), &env(has)).len();
    assert_eq!(gets(&[]), 1);
    assert_eq!(
        gets(&[("ANTHROPIC_API_KEY", " "), ("OPENAI_API_KEY", "x")]),
        1
    );
    assert_eq!(gets(&[("ANTHROPIC_API_KEY", "x")]), 0);
    assert_eq!(gets(&[("ANTHROPIC_AUTH_TOKEN", "x")]), 0);
}

#[cfg(unix)]
#[tokio::test]
async fn codex_keeps_its_key_itself() {
    let engine = engine_with(&AGENTS, &["codex"]);
    let codex = &engine.agents[1];
    engine.services.say(200, "{}");
    let put = || puts(HarnessId::CODEX, KeyService::OpenAi, OPENAI, false);
    let said = engine.changes(put()).await;
    assert!(
        said.contains("\"done\"") && !said.contains(OPENAI),
        "{said}"
    );
    assert_eq!(*lock(&codex.2.took), [Some(OPENAI.to_owned())]);
    assert_eq!(engine.kept(), "", "nothing of it is kept here");
    assert_eq!(engine.starts().await[1], []);

    // It says no, with the key in what it says.
    lock(&codex.2.took).clear();
    codex.2.refuses.store(true, Ordering::SeqCst);
    engine.services.say(200, "{}");
    let said = engine.changes(put()).await;
    let why = "Codex didn't take the key. Try again.";
    assert!(said.contains(why) && !said.contains(OPENAI), "{said}");
    let change = removes(HarnessId::CODEX, KeyService::OpenAi);
    let err = engine.core.handle(Request::ChangeKeys { change }).await;
    let err = err.unwrap_err().message;
    assert_eq!(err, "Codex's key couldn't be removed. Try again.");

    codex.2.refuses.store(false, Ordering::SeqCst);
    engine
        .changes(removes(HarnessId::CODEX, KeyService::OpenAi))
        .await;
    assert_eq!(lock(&codex.2.took).last(), Some(&None));
}

/// The same way in as the settings here have it.
#[cfg(unix)]
#[tokio::test]
async fn a_phone_signs_an_agent_in_with_a_key() {
    let engine = engine_with(&AGENTS, &["claude", "codex"]);
    let core = &engine.core;
    let codex = &engine.agents[1];
    let mut hears = core.subscribe();
    let mut told = move || {
        let mut all = Vec::new();
        while let Ok(one) = hears.try_recv() {
            if let crate::BusMsg::AgentChanged { agent } = one {
                all.push(agent.0);
            }
        }
        all
    };
    for (id, service, text) in [
        (HarnessId::CLAUDE, KeyService::Anthropic, ANTHROPIC),
        (HarnessId::CODEX, KeyService::OpenAi, OPENAI),
    ] {
        let put = || DeviceKey::Own(agent(id), service, key(text));
        engine.services.say(401, "{}");
        let (why, may_anyway) = core.put_device_key(put(), false).await.unwrap_err();
        assert!(!why.contains("made-up") && !may_anyway, "{why}");
        assert_eq!(told(), Vec::<String>::new());
        engine.services.say(200, "{}");
        core.put_device_key(put(), false).await.unwrap();
        assert_eq!(told(), [id]);
    }
    assert_eq!(*lock(&codex.2.took), [Some(OPENAI.to_owned())]);
    let shown = core.device_keys();
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].agent, Some(agent(HarnessId::CLAUDE)));
    assert!(!format!("{shown:?}").contains("made-up"));

    // Of Codex a phone hears how it is signed in, and of the others nothing.
    let of = |id| async move { core.device_sign_in(&agent(id)).await };
    assert_eq!(of(HarnessId::CODEX).await, None);
    *lock(&codex.2.is) = Some(AccountState::Key);
    *lock(&engine.agents[0].2.is) = Some(AccountState::SignedIn);
    assert_eq!(of(HarnessId::CODEX).await, Some(AccountState::Key));
    assert_eq!(of(HarnessId::CLAUDE).await, None);

    // Nobody else's, and not in the place of OpenCode's.
    let wrong = DeviceKey::Own(agent(HarnessId::CLAUDE), KeyService::OpenAi, key(OPENAI));
    let (why, _) = core.put_device_key(wrong, true).await.unwrap_err();
    assert_eq!(why, "That can't be set there.");
    core.remove_device_key(None, KeyService::Anthropic)
        .await
        .unwrap();
    assert_eq!(core.device_keys().len(), 1);
    told();
    for (id, service) in [
        (HarnessId::CLAUDE, KeyService::Anthropic),
        (HarnessId::CODEX, KeyService::OpenAi),
    ] {
        let gone = core.remove_device_key(Some(agent(id)), service);
        gone.await.unwrap();
        assert_eq!(told(), [id]);
    }
    assert!(core.device_keys().is_empty());
    assert_eq!(lock(&codex.2.took).last(), Some(&None));
}

#[cfg(unix)]
#[tokio::test]
async fn a_key_that_was_refused_or_stopped_goes_to_nobody() {
    let engine = engine_with(&AGENTS, &["codex"]);
    let codex = &engine.agents[1];
    engine.services.say(401, "{}");
    let put = |anyway| puts(HarnessId::CODEX, KeyService::OpenAi, OPENAI, anyway);
    let said = engine.changes(put(true)).await;
    assert!(said.contains("OpenAI refused this key"), "{said}");
    // The person calls it off while its service is asked.
    let core = Arc::downgrade(&engine.core);
    *lock(&engine.services.meanwhile) = Some(Box::new(move || {
        core.upgrade().unwrap().keys.begin(Some(HarnessId::CODEX));
    }));
    engine.services.say(200, "{}");
    let said = engine.changes(put(false)).await;
    assert!(said.contains(STOPPED), "{said}");
    assert!(lock(&codex.2.took).is_empty());
    // Nobody could tell: the person may give it all the same.
    engine.services.silent();
    let said = engine.changes(put(false)).await;
    assert!(said.contains(r#""may_anyway":true"#), "{said}");
    assert!(lock(&codex.2.took).is_empty());
    engine.services.silent();
    engine.changes(put(true)).await;
    assert_eq!(lock(&codex.2.took).len(), 1);
}

#[tokio::test]
async fn a_key_goes_only_where_it_belongs() {
    let engine = engine_with(&AGENTS, &[]);
    for (id, service) in [
        (HarnessId::CLAUDE, KeyService::OpenAi),
        (HarnessId::OPENCODE, KeyService::Anthropic),
        (HarnessId::COPILOT, KeyService::OpenAi),
    ] {
        for change in [puts(id, service, ANTHROPIC, true), removes(id, service)] {
            let err = engine.core.handle(Request::ChangeKeys { change }).await;
            assert_eq!(err.unwrap_err().message, "That can't be set there.");
        }
    }
    // There is no Codex here.
    let codex = puts(HarnessId::CODEX, KeyService::OpenAi, OPENAI, true);
    let said = engine.changes(codex).await;
    assert!(
        said.contains("Set up Codex first, then add a key."),
        "{said}"
    );
    assert!(engine.services.asked().is_empty());
}

/// It is ready with it, without an account, and signing in with one takes the
/// key away.
#[cfg(unix)]
/// What the plan has left, and which commands there are, is asked of who pays.
#[tokio::test]
async fn an_agent_is_asked_with_its_key_outside_a_chat_too() {
    let engine = engine_with(&AGENTS, &[]);
    for (id, service, text, name) in [
        (
            HarnessId::CLAUDE,
            KeyService::Anthropic,
            ANTHROPIC,
            "ANTHROPIC_API_KEY",
        ),
        (
            HarnessId::ANTIGRAVITY,
            KeyService::Gemini,
            GEMINI,
            loft_harness::SIGN_IN_KEY,
        ),
    ] {
        engine.services.say(200, "{}");
        engine.changes(puts(id, service, text, false)).await;
        let its = engine.agents.iter().find(|one| one.0 == id).unwrap();
        let harness = agent(id);
        let limits = Request::PlanLimits {
            harness: harness.clone(),
            refresh: true,
        };
        let commands = Request::ListCommands {
            harness,
            cwd: engine.dir.path().display().to_string(),
            thread_id: None,
        };
        for ask in [limits, commands] {
            engine.core.handle(ask.clone()).await.unwrap();
            let env = lock(&its.1).pop().unwrap();
            assert_eq!(env.get(name).map(String::as_str), Some(text), "{ask:?}");
        }
    }
}

/// One that only a key signs in goes on when another's plan is used up.
#[cfg(unix)]
#[tokio::test]
async fn an_agent_with_a_key_can_take_over() {
    let engine = engine_with(&AGENTS, &["claude", "codex"]);
    let chat = engine.chat(&engine.agents[1]).await;
    let can = async || {
        let all = engine.core.others_left(&chat, false).await;
        let all = all.into_iter().map(|one| (one.harness.0, one.signed_in));
        all.collect::<Vec<_>>()
    };
    assert_eq!(can().await, []);
    engine.services.say(200, "{}");
    let claude = puts(HarnessId::CLAUDE, KeyService::Anthropic, ANTHROPIC, false);
    engine.changes(claude).await;
    assert_eq!(can().await, [(HarnessId::CLAUDE.to_owned(), true)]);
}

/// As for a key that is kept here (`forget_own`, `remove`), and one agent's
/// is nothing to another's.
#[cfg(unix)]
#[tokio::test]
async fn codex_gets_no_key_that_was_taken_back_while_it_was_tried() {
    let engine = engine_with(&AGENTS, &["codex"]);
    let took = &engine.agents[1].2.took;
    let put = || puts(HarnessId::CODEX, KeyService::OpenAi, OPENAI, false);
    let meanwhile = |does: fn(&Core)| {
        let core = Arc::downgrade(&engine.core);
        *lock(&engine.services.meanwhile) = Some(Box::new(move || does(&core.upgrade().unwrap())));
        engine.services.say(200, "{}");
    };
    // Removed here, or signed in with the account.
    meanwhile(|core| core.keys.forget_own(&agent(HarnessId::CODEX)).unwrap());
    let said = engine.changes(put()).await;
    assert!(said.contains(STOPPED), "{said}");
    assert!(lock(took).is_empty());

    meanwhile(|core| _ = core.keys.begin(Some(HarnessId::CLAUDE)));
    let said = engine.changes(put()).await;
    assert!(said.contains("\"done\""), "{said}");
    assert_eq!(*lock(took), [Some(OPENAI.to_owned())]);

    // Each is called off by its name.
    let calls_off = |agent| Request::ChangeKeys {
        change: KeyChange::Cancel { agent },
    };
    let round = engine.core.keys.begin(Some(HarnessId::CODEX));
    let is_on = || engine.core.keys.is_on(Some(HarnessId::CODEX), round);
    for other in [None, Some(agent(HarnessId::CLAUDE)), Some(agent("another"))] {
        engine.core.handle(calls_off(other)).await.unwrap();
        assert!(is_on());
    }
    let codex = Some(agent(HarnessId::CODEX));
    engine.core.handle(calls_off(codex)).await.unwrap();
    assert!(!is_on());
}

#[cfg(unix)]
#[tokio::test]
async fn an_account_takes_the_place_of_a_key() {
    let engine = engine_with(&AGENTS, &["claude"]);
    engine.services.say(200, "{}");
    assert!(
        !engine
            .status(HarnessId::CLAUDE)
            .await
            .auth
            .unwrap()
            .signed_in
    );
    let claude = || puts(HarnessId::CLAUDE, KeyService::Anthropic, ANTHROPIC, false);
    engine.changes(claude()).await;
    let auth = engine.status(HarnessId::CLAUDE).await.auth.unwrap();
    assert!(auth.signed_in && auth.hint.is_none(), "{auth:?}");
    assert_eq!(auth.account.as_deref(), Some("API key"));

    engine
        .changes(removes(HarnessId::CLAUDE, KeyService::Anthropic))
        .await;
    let mut stands = engine.core.agent_setups();
    let signs_in = Request::SetUpAgent {
        harness: agent(HarnessId::CLAUDE),
        action: AgentAction::SignIn {
            from_elsewhere: false,
        },
    };
    let picks = Request::SetUpAgent {
        harness: agent(HarnessId::CLAUDE),
        action: AgentAction::Pick {
            way: "claudeai".into(),
        },
    };
    // It failed, and the person takes a key: that it did is over with it.
    let fails = engine.dir.path().join("fails");
    std::fs::write(&fails, "").unwrap();
    engine.core.handle(signs_in.clone()).await.unwrap();
    engine.core.handle(picks.clone()).await.unwrap();
    let has_failed =
        |all: &Vec<loft_protocol::AgentSetup>| all.iter().any(|one| !one.step.is_busy());
    let over = stands.wait_for(has_failed);
    drop(tokio::time::timeout(EVER, over).await.unwrap().unwrap());
    std::fs::remove_file(&fails).unwrap();
    engine.services.say(200, "{}");
    engine.changes(claude()).await;
    assert!(stands.borrow().is_empty() && engine.kept().contains(ANTHROPIC));

    engine.core.handle(signs_in.clone()).await.unwrap();
    engine.core.handle(picks.clone()).await.unwrap();
    // While that goes on there is no key to give.
    let said = engine.changes(claude()).await;
    let why = "Claude Code is being signed in right now.";
    assert!(said.contains(why), "{said}");
    std::fs::write(engine.dir.path().join("done"), "").unwrap();
    let over = stands.wait_for(|all| all.is_empty());
    tokio::time::timeout(EVER, over).await.unwrap().unwrap();
    assert!(!engine.kept().contains(ANTHROPIC));
    assert_eq!(engine.starts().await[0], []);
}

/// What a newer Aere keeps for an agent this one doesn't know stays there.
#[test]
fn a_key_of_an_unknown_agent_stays_in_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("private/keys.json");
    loft_config::private_dir(file.parent().unwrap()).unwrap();
    let there = r#"{"agent:newer":{"key":"made-up-of-another"},"agent:codex":{"key":"x"}}"#;
    loft_config::replace_private(&file, there.as_bytes()).unwrap();
    let keys = Keys::new(Some(file.clone()), None);
    assert!(keys.shown().is_empty());
    let one = Kept {
        key: Some(key(GEMINI)),
        ..Kept::default()
    };
    let slot = Slot::of(&agent(HarnessId::ANTIGRAVITY)).unwrap();
    keys.keep(keys.begin(slot.whose()), slot, one).unwrap();
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("agent:newer") && text.contains("agent:codex"));
    assert!(text.contains(r#""agent:antigravity""#), "{text}");
}

#[cfg(unix)]
#[tokio::test]
async fn antigravity_answers_nothing_outside_a_chat_with_a_key() {
    let engine = engine_with(&AGENTS, &["agy"]);
    engine.services.say(200, "{}");
    let put = puts(HarnessId::ANTIGRAVITY, KeyService::Gemini, GEMINI, false);
    engine.changes(put).await;
    let antigravity = agent(HarnessId::ANTIGRAVITY);
    let asked = engine.core.ask_once("a title?".into(), antigravity, None);
    let err = asked.await.unwrap_err().message;
    assert!(err.contains("with an API key"), "{err}");
}
