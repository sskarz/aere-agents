//! Who gets the keys, through the whole engine: OpenCode does and no other agent, and no answer says one.

use super::*;
use crate::tests::{new_thread, thread_snapshot, wait_for};
use loft_harness::fake::FakeHarness;
use loft_harness::{Capabilities, Harness, SessionConfig, SessionHandle};
use loft_protocol::{
    AccountState, AgentAccount, DecisionKind, Request, RequestStatus, Thread, ThreadStatus,
    TurnStatus,
};
use loft_store::Store;
use std::sync::atomic::AtomicBool;

/// The fake agent under another's name, and what each start of it was given.
#[derive(Clone)]
pub(super) struct Named(
    pub(super) &'static str,
    pub(super) Arc<Mutex<Vec<HashMap<String, String>>>>,
    pub(super) Arc<Itself>,
);

/// One that keeps a key itself: what it was handed.
#[derive(Default)]
pub(super) struct Itself {
    pub(super) took: Mutex<Vec<Option<String>>>,
    pub(super) refuses: AtomicBool,
    /// How it says it is signed in.
    pub(super) is: Mutex<Option<AccountState>>,
}

impl Harness for Named {
    fn id(&self) -> HarnessId {
        HarnessId(self.0.into())
    }

    fn capabilities(&self) -> Capabilities {
        FakeHarness.capabilities()
    }

    fn take_key(
        &self,
        _: &HashMap<String, String>,
        _: Option<PathBuf>,
        key: Option<&SecretString>,
    ) -> anyhow::Result<()> {
        let key = key.map(|key| key.expose().to_owned());
        if self.2.refuses.load(Ordering::SeqCst) {
            anyhow::bail!("no such key: {key:?}");
        }
        lock(&self.2.took).push(key);
        Ok(())
    }

    fn accounts(
        &self,
        _: &HashMap<String, String>,
        _: Option<PathBuf>,
    ) -> anyhow::Result<Option<Vec<AgentAccount>>> {
        let state = lock(&self.2.is).ok_or_else(|| anyhow::anyhow!("not now"))?;
        Ok(Some(vec![AgentAccount {
            id: "it".into(),
            name: "A plan".into(),
            label: None,
            state,
        }]))
    }

    fn plan_limits(
        &self,
        env: &HashMap<String, String>,
        _: Option<PathBuf>,
    ) -> anyhow::Result<Option<serde_json::Value>> {
        lock(&self.1).push(env.clone());
        Ok(Some(serde_json::json!({})))
    }

    fn list_commands(
        &self,
        env: &HashMap<String, String>,
        _: Option<PathBuf>,
        _: &str,
        _: loft_harness::ProjectFiles,
    ) -> anyhow::Result<Vec<loft_protocol::SlashCommandInfo>> {
        lock(&self.1).push(env.clone());
        Ok(Vec::new())
    }

    fn open_session(&self, cfg: SessionConfig) -> anyhow::Result<SessionHandle> {
        lock(&self.1).push((*cfg.env).clone());
        FakeHarness.open_session(cfg)
    }
}

pub(super) struct Engine<const N: usize = 4> {
    pub(super) core: Arc<Core>,
    pub(super) services: Arc<Services>,
    pub(super) agents: [Named; N],
    pub(super) dir: tempfile::TempDir,
}

fn engine() -> Engine<2> {
    engine_with(&[HarnessId::OPENCODE, HarnessId::CODEX], &[])
}

/// With `there` installed: programs nobody is signed in to, whose sign-in
/// waits for a file `done`, or `fails`. (They are shell scripts: not on Windows.)
#[cfg_attr(not(unix), allow(unused_variables))]
pub(super) fn engine_with<const N: usize>(agents: &[&'static str; N], there: &[&str]) -> Engine<N> {
    let dir = tempfile::tempdir().unwrap();
    let services = Arc::new(Services::default());
    let agents = agents.map(|id| Named(id, Arc::default(), Arc::default()));
    let bin = dir.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    for name in there {
        let done = dir.path().join("done");
        let script = format!(
            "#!/bin/sh\n[ \"$*\" = 'auth login' ] || exit 1\n\
             while [ ! -e '{}' ]; do [ ! -e '{}' ] || exit 1; sleep 0.02; done\n",
            done.display(),
            dir.path().join("fails").display()
        );
        #[cfg(unix)]
        loft_config::write_program(&bin.join(name), script).unwrap();
    }
    let path = format!(
        "{0}{1}/usr/bin{1}/bin",
        bin.display(),
        loft_config::PATH_SEPARATOR
    );
    let env = [("PATH", path), ("HOME", dir.path().display().to_string())];
    let opts = crate::CoreOptions {
        paths: Some(loft_config::Paths::new(dir.path().join("home"))),
        secrets_dir: dir.path().join("secrets"),
        web: Some(services.clone()),
        env: Arc::new(env.map(|(k, v)| (k.to_owned(), v)).into()),
        ..Default::default()
    };
    let store = Store::open(&dir.path().join("db.sqlite")).unwrap();
    let all = agents.clone().map(|one| Arc::new(one) as Arc<dyn Harness>);
    let mut all = Vec::from(all);
    all.push(Arc::new(FakeHarness));
    Engine {
        core: Core::new(store, all, opts),
        services,
        agents,
        dir,
    }
}

impl<const N: usize> Engine<N> {
    pub(super) async fn changes(&self, change: KeyChange) -> String {
        let answer = self.core.handle(Request::ChangeKeys { change }).await;
        serde_json::to_string(&answer.unwrap()).unwrap()
    }

    /// A chat with that agent.
    pub(super) async fn chat(&self, agent: &Named) -> Thread {
        let dir = self.dir.path().join(agent.0);
        std::fs::create_dir_all(&dir).unwrap();
        let thread = new_thread(&self.core, &dir).await;
        let request = Request::CreateThread {
            project_id: thread.project_id,
            harness: agent.id(),
            title: None,
        };
        match self.core.handle(request).await.unwrap() {
            Response::Thread { thread } => thread,
            other => panic!("{other:?}"),
        }
    }

    pub(super) async fn says(&self, thread: &Thread, text: &str) {
        let request = Request::SendMessage {
            thread_id: thread.id.clone(),
            text: text.into(),
            attachments: vec![],
        };
        self.core.handle(request).await.unwrap();
    }

    pub(super) async fn answered(&self, thread: &Thread, times: usize) {
        wait_for(&self.core, &thread.id, |thread, turns| {
            let done = turns.iter().filter(|t| t.status == TurnStatus::Completed);
            done.count() == times && thread.status == ThreadStatus::Idle
        })
        .await;
    }
}

/// The key of each start.
fn given(agent: &Named) -> Vec<Option<String>> {
    let starts = lock(&agent.1);
    let key = |env: &HashMap<String, String>| env.get("ANTHROPIC_API_KEY").cloned();
    starts.iter().map(key).collect()
}

fn anthropic() -> KeyChange {
    KeyChange::Key {
        service: KeyService::Anthropic,
        agent: None,
        key: key(ANTHROPIC),
        anyway: false,
    }
}

const GONE: KeyChange = KeyChange::Remove {
    service: KeyService::Anthropic,
    agent: None,
};

#[tokio::test]
async fn opencode_gets_the_keys_nobody_else_does_and_no_answer_has_one() {
    let engine = engine();
    engine.services.say(200, "{}");
    let mut said = engine.changes(anthropic()).await;
    assert!(said.contains("sk-ant-…0001"), "{said}");
    let list = engine.core.handle(Request::ServiceKeys).await.unwrap();
    said += &serde_json::to_string(&list).unwrap();
    assert!(!said.contains(ANTHROPIC), "{said}");

    let home = loft_config::Paths::new(engine.dir.path().join("home"));
    let file = home.private_dir().join("keys.json");
    let kept = || std::fs::read_to_string(&file).unwrap();
    assert!(kept().contains(ANTHROPIC));

    let mut chats = Vec::new();
    for agent in &engine.agents {
        let chat = engine.chat(agent).await;
        engine.says(&chat, "hello").await;
        engine.answered(&chat, 1).await;
        chats.push(chat);
    }
    let [opencode, codex] = &engine.agents;
    assert_eq!(given(opencode), [Some(ANTHROPIC.to_owned())]);
    assert_eq!(given(codex), [None]);

    // Its agent waited for the next message with it, and starts again without. The other's goes on.
    assert!(!engine.changes(GONE).await.contains(ANTHROPIC));
    assert!(!kept().contains(ANTHROPIC));
    for chat in &chats {
        engine.says(chat, "hello").await;
        engine.answered(chat, 2).await;
    }
    assert_eq!(given(opencode), [Some(ANTHROPIC.to_owned()), None]);
    assert_eq!(given(codex), [None]);
}

/// What it does isn't stopped for that, but it has the key no longer than that takes.
#[tokio::test]
async fn an_agent_at_work_loses_a_removed_key_once_it_is_done() {
    let engine = engine();
    engine.services.say(200, "{}");
    engine.changes(anthropic()).await;
    let [opencode, _] = &engine.agents;
    let chat = engine.chat(opencode).await;
    engine.says(&chat, "approve").await;
    wait_for(&engine.core, &chat.id, |thread, _| {
        thread.status == ThreadStatus::WaitingApproval
    })
    .await;
    engine.changes(GONE).await;
    let (_, _, _, requests) = thread_snapshot(&engine.core, &chat.id);
    let open = requests.iter().find(|r| r.status == RequestStatus::Open);
    let answer = Request::RespondRequest {
        thread_id: chat.id.clone(),
        request_id: open.expect("it was stopped").id.clone(),
        decision: DecisionKind::AllowOnce,
        reply: None,
    };
    engine.core.handle(answer).await.unwrap();
    engine.answered(&chat, 1).await;
    engine.says(&chat, "hello").await;
    engine.answered(&chat, 2).await;
    assert_eq!(given(opencode), [Some(ANTHROPIC.to_owned()), None]);
}
