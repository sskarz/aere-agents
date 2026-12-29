// Changed for Aere Agents: new here.
//! What pays for a chat, with an agent that says what the test wants.

use super::*;
use crate::tests::{new_thread, wait_for};
use loft_harness::{HarnessEvent, SessionCommand, SessionConfig, SessionEnds, SessionHandle};
use loft_protocol::{ModelInfo, Pay};
use std::collections::BTreeMap;
use std::time::Instant;

/// Only something that never comes takes that long.
const EVER: Duration = Duration::from_secs(60);

#[derive(Default)]
struct Says {
    /// Its models when it is asked for them.
    models: Mutex<Vec<ModelInfo>>,
    /// What pays for each, when it is asked for that. By model.
    pays: Mutex<HashMap<String, Pay>>,
    listed: std::sync::atomic::AtomicUsize,
    asked: std::sync::atomic::AtomicUsize,
    /// Signs somebody in while it is asked.
    meanwhile: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

struct Agent {
    says: Arc<Says>,
    by_model: bool,
    sessions: tokio::sync::mpsc::UnboundedSender<SessionEnds>,
}

impl Harness for Agent {
    fn id(&self) -> HarnessId {
        HarnessId(HarnessId::FAKE.into())
    }

    fn capabilities(&self) -> loft_harness::Capabilities {
        Default::default()
    }

    fn open_session(&self, _cfg: SessionConfig) -> anyhow::Result<SessionHandle> {
        let (handle, ends) = SessionHandle::pair();
        let _ = self.sessions.send(ends);
        Ok(handle)
    }

    fn list_models(
        &self,
        _env: &HashMap<String, String>,
        _binary: Option<PathBuf>,
    ) -> anyhow::Result<loft_harness::Offered> {
        self.says.listed.fetch_add(1, Ordering::SeqCst);
        Ok(loft_harness::Offered {
            models: lock(&self.says.models).clone(),
            modes: Vec::new(),
        })
    }

    fn pays_by_model(&self) -> bool {
        self.by_model
    }

    fn say_who_pays(
        &self,
        _env: &HashMap<String, String>,
        _binary: Option<PathBuf>,
        models: &mut [ModelInfo],
    ) -> anyhow::Result<()> {
        self.says.asked.fetch_add(1, Ordering::SeqCst);
        let pays = lock(&self.says.pays).clone();
        if let Some(happens) = lock(&self.says.meanwhile).take() {
            happens();
        }
        for model in models {
            model.pay = pays.get(&model.id).cloned();
        }
        Ok(())
    }
}

struct Lab {
    core: Arc<Core>,
    says: Arc<Says>,
    sessions: tokio::sync::mpsc::UnboundedReceiver<SessionEnds>,
    events: tokio::sync::broadcast::Receiver<BusMsg>,
    dir: tempfile::TempDir,
}

fn fake() -> HarnessId {
    HarnessId(HarnessId::FAKE.into())
}

/// `company/name`, or a name alone.
fn model(id: &str, pay: Option<Pay>) -> ModelInfo {
    ModelInfo {
        id: id.into(),
        display_name: id.into(),
        group: id.split_once('/').map(|(company, _)| company.into()),
        pay,
        ..Default::default()
    }
}

fn plan() -> Option<Pay> {
    Pay::plan("max")
}

fn key() -> Option<Pay> {
    Some(Pay::api_key().from_shell("A_KEY"))
}

fn is_change(said: &BusMsg) -> bool {
    matches!(said, BusMsg::Event(e) if matches!(&e.event, Event::ModelsChanged { harness } if *harness == fake()))
}

impl Lab {
    fn new(by_model: bool, models: Vec<ModelInfo>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let says = Arc::new(Says::default());
        *lock(&says.models) = models;
        let (tx, sessions) = tokio::sync::mpsc::unbounded_channel();
        let agent = Agent {
            says: says.clone(),
            by_model,
            sessions: tx,
        };
        let core = Core::new(
            Store::open(&dir.path().join("db.sqlite")).unwrap(),
            vec![Arc::new(agent)],
            CoreOptions::default(),
        );
        Self {
            events: core.subscribe(),
            core,
            says,
            sessions,
            dir,
        }
    }

    async fn list(&self, refresh: bool) -> (Vec<Option<Pay>>, BTreeMap<ThreadId, Option<Pay>>) {
        let harness = fake();
        let ask = Request::ListModels { harness, refresh };
        let Response::Models { models, chats, .. } = self.core.handle(ask).await.unwrap() else {
            panic!()
        };
        (models.into_iter().map(|m| m.pay).collect(), chats)
    }

    /// Until windows are told of a change.
    async fn changed(&mut self) {
        let told = async {
            loop {
                if is_change(&self.events.recv().await.unwrap()) {
                    return;
                }
            }
        };
        tokio::time::timeout(EVER, told).await.expect("nobody told");
    }

    /// Whether windows were told of a change since, all of it being done.
    fn was_changed(&mut self) -> bool {
        let events = std::iter::from_fn(|| self.events.try_recv().ok());
        events.filter(is_change).count() > 0
    }

    /// Until nobody asks the agent any more.
    async fn rest(&self) {
        let end = Instant::now() + EVER;
        while self.core.is_asking_who_pays() {
            assert!(Instant::now() < end, "it is asked and asked");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// A chat whose agent runs.
    async fn chat(&mut self) -> (Thread, SessionEnds) {
        let thread = new_thread(&self.core, self.dir.path()).await;
        let ends = self.send(&thread).await;
        (thread, ends)
    }

    async fn send(&mut self, thread: &Thread) -> SessionEnds {
        let message = Request::SendMessage {
            thread_id: thread.id.clone(),
            text: "go".into(),
            attachments: vec![],
        };
        self.core.handle(message).await.unwrap();
        let mut ends = self.sessions.recv().await.unwrap();
        ends.emit(HarnessEvent::SessionReady {
            native_session_id: "native".into(),
            model: None,
            slash_commands: vec![],
            models: vec![],
        });
        loop {
            if let SessionCommand::StartTurn(_) = ends.commands.recv().await.unwrap() {
                break;
            }
        }
        ends
    }

    /// The agent says it, and the engine has heard it.
    async fn says(&self, thread: &Thread, ends: &SessionEnds, event: HarnessEvent) {
        let before = self.turns(thread);
        ends.emit(event);
        ends.emit(HarnessEvent::TurnStarted);
        ends.emit(HarnessEvent::TurnCompleted {
            status: loft_protocol::TurnStatus::Completed,
            usage: None,
            error: None,
        });
        // (The first of them is the message's own turn.)
        wait_for(&self.core, &thread.id, |_, turns| {
            let done = turns.iter().filter(|t| t.status.is_terminal()).count();
            done > before
        })
        .await;
    }

    fn turns(&self, thread: &Thread) -> usize {
        let (_, turns, ..) = crate::tests::thread_snapshot(&self.core, &thread.id);
        turns.iter().filter(|t| t.status.is_terminal()).count()
    }

    fn listed(&self) -> usize {
        self.says.listed.load(Ordering::SeqCst)
    }

    fn asked(&self) -> usize {
        self.says.asked.load(Ordering::SeqCst)
    }
}

#[tokio::test]
async fn a_chat_that_something_else_pays_for_says_so_itself() {
    let mut lab = Lab::new(false, vec![model("a", plan()), model("b", plan())]);
    assert_eq!(lab.list(false).await, (vec![plan(), plan()], [].into()));
    let (chat, ends) = lab.chat().await;
    let (other, _other_ends) = lab.chat().await;
    lab.was_changed();

    // As the models say: there is nothing to tell.
    lab.says(&chat, &ends, HarnessEvent::Pays(plan())).await;
    assert!(!lab.was_changed());
    assert_eq!(lab.list(false).await.1, [].into());
    assert_eq!(lab.listed(), 1);

    // Its project brings a key. The other chat goes on with the plan.
    lab.says(&chat, &ends, HarnessEvent::Pays(key())).await;
    lab.rest().await;
    assert!(lab.was_changed());
    let (models, chats) = lab.list(false).await;
    assert_eq!(models, [plan(), plan()]);
    assert_eq!(chats, [(chat.id.clone(), key())].into());
    // It was asked once more, in case somebody signed in elsewhere, and not again and again.
    assert_eq!(lab.listed(), 2);
    lab.says(&chat, &ends, HarnessEvent::Pays(key())).await;
    lab.rest().await;
    assert!(!lab.was_changed());
    assert_eq!(lab.listed(), 2);

    // It doesn't say any more what pays: neither does the chat.
    lab.says(&chat, &ends, HarnessEvent::Pays(None)).await;
    assert!(lab.was_changed());
    assert_eq!(lab.list(false).await.1, [(chat.id.clone(), None)].into());

    // An agent isn't told what other chats run on.
    let Response::Models { chats, .. } = lab.core.models_for_agent(&fake()).await.unwrap() else {
        panic!()
    };
    assert!(chats.is_empty());

    lab.says(&chat, &ends, HarnessEvent::Pays(plan())).await;
    assert!(lab.was_changed());
    assert_eq!(lab.list(false).await.1, [].into());
    drop(other);
}

#[tokio::test]
async fn another_account_counts_for_every_chat() {
    let mut lab = Lab::new(false, vec![model("a", plan())]);
    lab.list(false).await;
    let (chat, ends) = lab.chat().await;
    // The person signed in with a key in a terminal: the next chat's session says it.
    *lock(&lab.says.models) = vec![model("a", key())];
    lab.says(&chat, &ends, HarnessEvent::Pays(key())).await;
    lab.rest().await;
    assert!(lab.was_changed());
    assert_eq!(lab.list(false).await, (vec![key()], [].into()));

    // And in the app itself: what was known is gone.
    *lock(&lab.says.models) = vec![model("a", None)];
    lab.core.forget_agent(&fake());
    assert!(lab.was_changed());
    assert_eq!(lab.list(false).await, (vec![None], [].into()));
}

#[tokio::test]
async fn a_deleted_chat_leaves_nothing() {
    let mut lab = Lab::new(false, vec![model("a", plan())]);
    lab.list(false).await;
    let (chat, ends) = lab.chat().await;
    lab.says(&chat, &ends, HarnessEvent::Pays(key())).await;
    lab.rest().await;
    assert_eq!(lab.list(false).await.1.len(), 1);
    drop(ends);
    let thread_id = chat.id.clone();
    let delete = Request::DeleteThread { thread_id };
    lab.core.handle(delete).await.unwrap();
    assert_eq!(lab.list(false).await.1, [].into());
}

/// OpenCode's come from several companies, and it is asked beside the list.
#[tokio::test]
async fn each_companys_models_say_what_pays_for_them() {
    let all = vec![
        model("go/a", None),
        model("key/b", None),
        model("odd/c", None),
    ];
    let mut lab = Lab::new(true, all.clone());
    *lock(&lab.says.pays) = [("go/a", plan()), ("key/b", key())]
        .into_iter()
        .filter_map(|(id, pay)| Some((id.to_owned(), pay?)))
        .collect();
    let expected = vec![plan(), key(), None];

    // The list doesn't wait for it.
    assert_eq!(lab.list(false).await.0, [None, None, None]);
    lab.changed().await;
    lab.rest().await;
    assert_eq!(lab.list(false).await.0, expected);
    assert_eq!(lab.asked(), 1);

    // Sessions list the same models over and over: it isn't asked for each.
    lab.core.set_models(&fake(), all.clone());
    lab.rest().await;
    assert!(!lab.was_changed());
    assert_eq!((lab.list(false).await.0, lab.asked()), (expected, 1));

    // One of somebody new: it is.
    let mut more = all;
    more.push(model("new/d", None));
    lock(&lab.says.pays).insert("new/d".into(), Pay::balance("Balance"));
    lab.core.set_models(&fake(), more);
    lab.rest().await;
    assert!(lab.was_changed());
    let pays = lab.list(false).await.0;
    assert_eq!(pays, [plan(), key(), None, Some(Pay::balance("Balance"))]);
    assert_eq!(lab.asked(), 2);
}

/// What an agent said before somebody signed in doesn't stand after it.
#[tokio::test(flavor = "multi_thread")]
async fn a_sign_in_while_it_is_asked_is_asked_about_too() {
    let lab = Lab::new(true, vec![model("go/a", None)]);
    let (core, says) = (lab.core.clone(), lab.says.clone());
    lock(&lab.says.pays).insert("go/a".into(), key().unwrap());
    *lock(&lab.says.meanwhile) = Some(Box::new(move || {
        lock(&says.pays).insert("go/a".into(), plan().unwrap());
        core.forget_agent(&fake());
    }));
    lab.list(false).await;
    lab.rest().await;
    lab.list(false).await;
    lab.rest().await;
    assert_eq!(lab.list(false).await.0, [plan()]);
}
