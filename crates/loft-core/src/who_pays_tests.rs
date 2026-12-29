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
    /// It doesn't say who pays.
    is_silent: std::sync::atomic::AtomicBool,
    /// What happens while it is asked who pays, and for its models.
    meanwhile: Mutex<Option<Happens>>,
    while_listing: Mutex<Option<Happens>>,
}

type Happens = Box<dyn FnOnce() + Send>;

struct Agent {
    id: &'static str,
    says: Arc<Says>,
    by_model: bool,
    sessions: tokio::sync::mpsc::UnboundedSender<SessionEnds>,
}

impl Harness for Agent {
    fn id(&self) -> HarnessId {
        HarnessId(self.id.into())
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
        let models = lock(&self.says.models).clone();
        if let Some(happens) = lock(&self.says.while_listing).take() {
            happens();
        }
        let modes = Vec::new();
        Ok(loft_harness::Offered { models, modes })
    }

    fn pays_by_model(&self) -> bool {
        self.by_model
    }

    fn say_who_pays(
        &self,
        _env: &HashMap<String, String>,
        _binary: Option<PathBuf>,
        models: &mut [ModelInfo],
    ) -> anyhow::Result<Option<loft_harness::AskPlan>> {
        self.says.asked.fetch_add(1, Ordering::SeqCst);
        anyhow::ensure!(!self.says.is_silent.load(Ordering::SeqCst), "no answer");
        let pays = lock(&self.says.pays).clone();
        if let Some(happens) = lock(&self.says.meanwhile).take() {
            happens();
        }
        for model in models {
            model.pay = pays.get(&model.id).cloned();
        }
        Ok(None)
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

/// Another agent, that says the same.
const OTHER: &str = "other";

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
        let agent = |id| -> Arc<dyn Harness> {
            Arc::new(Agent {
                id,
                says: says.clone(),
                by_model,
                sessions: tx.clone(),
            })
        };
        let core = Core::new(
            Store::open(&dir.path().join("db.sqlite")).unwrap(),
            vec![agent(HarnessId::FAKE), agent(OTHER)],
            CoreOptions {
                paths: Some(loft_config::Paths::new(dir.path().join("home"))),
                ..Default::default()
            },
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

    /// How often windows were told of a change since, all of it being done.
    fn changes(&mut self) -> usize {
        let events = std::iter::from_fn(|| self.events.try_recv().ok());
        events.filter(is_change).count()
    }

    fn was_changed(&mut self) -> bool {
        self.changes() > 0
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
        let ends = tokio::time::timeout(EVER, self.sessions.recv()).await;
        let mut ends = ends.expect("no session").unwrap();
        ends.emit(HarnessEvent::SessionReady {
            native_session_id: "native".into(),
            model: None,
            slash_commands: vec![],
            models: vec![],
        });
        loop {
            let next = tokio::time::timeout(EVER, ends.commands.recv()).await;
            if let SessionCommand::StartTurn(_) = next.expect("no message").unwrap() {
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

    // An agent isn't told what the person pays with.
    let Response::Models { models, chats, .. } = lab.core.models_for_agent(&fake()).await.unwrap()
    else {
        panic!()
    };
    assert!(chats.is_empty() && models.iter().all(|m| m.pay.is_none()));

    lab.says(&chat, &ends, HarnessEvent::Pays(plan())).await;
    assert!(lab.was_changed());
    assert_eq!(lab.list(false).await.1, [].into());
    drop(other);
}

#[tokio::test]
async fn another_account_counts_for_every_chat() {
    let mut lab = Lab::new(false, vec![model("a", plan())]);
    lab.list(false).await;
    let (old, old_ends) = lab.chat().await;
    lab.says(&old, &old_ends, HarnessEvent::Pays(plan())).await;
    let (chat, ends) = lab.chat().await;
    lab.changes();
    // The person signed in with a key in a terminal: the next chat's session says it.
    *lock(&lab.says.models) = vec![model("a", key())];
    lab.says(&chat, &ends, HarnessEvent::Pays(key())).await;
    lab.rest().await;
    // Once for this chat, once for all.
    assert_eq!(lab.changes(), 2);
    // The one that runs since before goes on with the plan, until it ends.
    let still = [(old.id.clone(), plan())].into();
    assert_eq!(lab.list(false).await, (vec![key()], still));
    old_ends.emit(HarnessEvent::Exited {
        code: Some(0),
        stderr_tail: String::new(),
    });
    lab.changed().await;
    assert_eq!(lab.list(false).await, (vec![key()], [].into()));

    // And in the app itself.
    *lock(&lab.says.models) = vec![model("a", None)];
    lab.core.forget_agent(&fake());
    assert!(lab.was_changed());
    let still = [(chat.id.clone(), key())].into();
    assert_eq!(lab.list(false).await, (vec![None], still));
    ends.emit(HarnessEvent::Exited {
        code: Some(0),
        stderr_tail: String::new(),
    });
    lab.changed().await;
    assert_eq!(lab.list(false).await, (vec![None], [].into()));
}

/// Its project brings the key: that counts between two sessions too, and whoever signs in.
#[tokio::test]
async fn a_projects_own_key_stays_the_chats() {
    let mut lab = Lab::new(false, vec![model("a", plan())]);
    lab.list(false).await;
    let (chat, ends) = lab.chat().await;
    lab.says(&chat, &ends, HarnessEvent::Pays(key())).await;
    lab.rest().await;
    let own: BTreeMap<_, _> = [(chat.id.clone(), key())].into();
    ends.emit(HarnessEvent::Exited {
        code: Some(0),
        stderr_tail: String::new(),
    });
    wait_for(&lab.core, &chat.id, |_, _| {
        !lock(&lab.core.who_pays.0).chats[&chat.id].is_live
    })
    .await;
    assert_eq!(lab.list(false).await.1, own);
    *lock(&lab.says.models) = vec![model("a", Pay::plan("pro"))];
    lab.core.forget_agent(&fake());
    assert_eq!(lab.list(false).await.1, own);
}

/// What the old agent says late isn't the new one's.
#[tokio::test]
async fn a_chat_with_another_agent_has_nothing_of_the_old_one() {
    let mut lab = Lab::new(false, vec![model("a", plan())]);
    lab.list(false).await;
    let (chat, ends) = lab.chat().await;
    lab.says(&chat, &ends, HarnessEvent::Pays(key())).await;
    lab.rest().await;
    let other = || HarnessId(OTHER.into());
    // (Its models say the plan too.)
    lab.core.list_models(&other(), false).await.unwrap();
    let thread_id = chat.id.clone();
    let switch = Request::SetThreadHarness {
        thread_id,
        harness: other(),
        model: None,
        effort: None,
    };
    lab.core.handle(switch).await.unwrap();
    ends.emit(HarnessEvent::Pays(key()));
    drop(ends);
    let ends = lab.send(&chat).await;
    let harness = other();
    let refresh = false;
    let ask = || Request::ListModels {
        harness: harness.clone(),
        refresh,
    };
    let chats = async || match lab.core.handle(ask()).await.unwrap() {
        Response::Models { chats, .. } => chats,
        _ => panic!(),
    };
    assert_eq!(chats().await, [].into());
    lab.says(&chat, &ends, HarnessEvent::Pays(None)).await;
    assert_eq!(chats().await, [(chat.id.clone(), None)].into());
}

/// Saved in the app's settings: another key, which isn't the shell's.
#[tokio::test]
async fn another_key_in_settings_is_seen() {
    let mut lab = Lab::new(false, vec![model("a", plan())]);
    let paths = lab.core.opts.paths.clone().unwrap();
    std::fs::create_dir_all(paths.config_file().parent().unwrap()).unwrap();
    let save = async |lab: &Lab, text: &str| {
        std::fs::write(paths.config_file(), text).unwrap();
        lab.core.handle(Request::ReloadConfig).await.unwrap();
    };
    lab.list(false).await;
    // Something else was saved: it isn't started again for that.
    save(&lab, "[ui]\ntheme = \"dark\"\n").await;
    assert!(!lab.was_changed());
    lab.list(false).await;
    assert_eq!(lab.listed(), 1);

    *lock(&lab.says.models) = vec![model("a", key())];
    let with_key = "[[harness.acp]]\nid = \"fake\"\nname = \"Fake\"\ncommand = \"fake\"\nenv = { A_KEY = \"made-up\" }\n";
    save(&lab, with_key).await;
    assert!(lab.was_changed());
    let (models, _) = lab.list(false).await;
    let lines = models[0].as_ref().unwrap().lines();
    assert_eq!(lines, ["API key", "Saved in Aere"]);
}

/// As after a sign-in, when each window and phone wants to know.
#[tokio::test(flavor = "multi_thread")]
async fn all_who_ask_at_once_get_one_answer() {
    let lab = Lab::new(false, vec![model("a", plan())]);
    // It takes a while: until all have asked.
    let wait = || {
        let core = lab.core.clone();
        Box::new(move || {
            let listing = core.who_pays.listing(&fake());
            let end = std::time::Instant::now() + EVER;
            // (The one that asks holds it too, and we do here.)
            while Arc::strong_count(&listing) < 8 + 2 && std::time::Instant::now() < end {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        })
    };
    *lock(&lab.says.while_listing) = Some(wait());
    let all: Vec<_> = (0..8)
        .map(|_| {
            let core = lab.core.clone();
            tokio::spawn(async move { core.list_models(&fake(), false).await.is_ok() })
        })
        .collect();
    for one in all {
        assert!(one.await.unwrap());
    }
    assert_eq!(lab.listed(), 1);

    // Somebody signs in while it is listed: what it said is from before.
    lab.core.forget_agent(&fake());
    let (core, says) = (lab.core.clone(), lab.says.clone());
    *lock(&lab.says.while_listing) = Some(Box::new(move || {
        *lock(&says.models) = vec![model("a", key())];
        core.forget_agent(&fake());
    }));
    assert_eq!(lab.list(false).await.0, [key()]);
    assert_eq!(lab.listed(), 3);
}

/// Whoever waited for one that fails doesn't have it started once more.
#[tokio::test(flavor = "multi_thread")]
async fn all_who_ask_at_once_get_one_error() {
    let lab = Lab::new(false, vec![]);
    let core = lab.core.clone();
    *lock(&lab.says.while_listing) = Some(Box::new(move || {
        let listing = core.who_pays.listing(&fake());
        let end = std::time::Instant::now() + EVER;
        while Arc::strong_count(&listing) < 8 + 2 && std::time::Instant::now() < end {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        panic!("it doesn't start");
    }));
    let all: Vec<_> = (0..8)
        .map(|_| {
            let core = lab.core.clone();
            tokio::spawn(async move { core.list_models(&fake(), false).await.is_err() })
        })
        .collect();
    for one in all {
        assert!(one.await.unwrap());
    }
    assert_eq!(lab.listed(), 1);
    // Later it is tried again.
    assert!(lab.core.list_models(&fake(), false).await.is_ok());
    assert_eq!(lab.listed(), 2);
    // A name that nobody has leaves nothing.
    let nobody = HarnessId("made up".into());
    assert!(lab.core.list_models(&nobody, false).await.is_err());
    assert!(!lock(&lab.core.who_pays.0).agents.contains_key(&nobody));
}

/// Soon after it was asked, somebody signs in to another account: what the next chat says has it asked again.
#[tokio::test]
async fn another_account_counts_soon_after_too() {
    let mut lab = Lab::new(false, vec![model("a", plan())]);
    lab.list(false).await;
    let (own, own_ends) = lab.chat().await;
    lab.says(&own, &own_ends, HarnessEvent::Pays(key())).await;
    lab.rest().await;
    let pro = || Pay::plan("pro");
    *lock(&lab.says.models) = vec![model("a", pro())];
    let (chat, ends) = lab.chat().await;
    lab.says(&chat, &ends, HarnessEvent::Pays(pro())).await;
    lab.rest().await;
    let still = [(own.id.clone(), key())].into();
    assert_eq!(lab.list(false).await, (vec![pro()], still));
    // Saying the same again asks nothing.
    let listed = lab.listed();
    lab.says(&own, &own_ends, HarnessEvent::Pays(key())).await;
    lab.rest().await;
    assert_eq!(lab.listed(), listed);
}

/// The shell has another key now. (What else is in there differs every time.)
#[tokio::test]
async fn another_key_in_the_shell_is_seen() {
    let mut lab = Lab::new(false, vec![model("a", plan())]);
    let env = |all: &[(&str, &str)]| {
        let all = all
            .iter()
            .map(|(name, value)| ((*name).into(), (*value).into()));
        Arc::new(all.collect::<HashMap<String, String>>())
    };
    lab.core.update_env(env(&[("PATH", "/bin")]));
    lab.list(false).await;
    lab.changes();
    lab.core
        .update_env(env(&[("PATH", "/bin"), ("SHLVL", "2")]));
    assert!(!lab.was_changed());
    let with_key = env(&[("PATH", "/bin"), ("ANTHROPIC_API_KEY", "made-up")]);
    lab.core.update_env(with_key);
    assert!(lab.was_changed());
    lab.list(false).await;
    assert_eq!(lab.listed(), 2);
}

/// A session is on a model of its own: a new chat isn't.
#[tokio::test]
async fn a_new_chat_starts_with_what_the_agent_starts_with() {
    let on = |usual: &str| {
        ["go/a", "key/b"].map(|id| ModelInfo {
            is_default: id == usual,
            ..model(id, None)
        })
    };
    let lab = Lab::new(true, on("go/a").to_vec());
    lab.list(false).await;
    lab.core.set_models(&fake(), on("key/b").to_vec());
    let models = lab.core.known_models(&fake());
    assert_eq!(models.iter().find(|m| m.is_default).unwrap().id, "go/a");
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

/// Better nothing than what may have paid last time.
#[tokio::test]
async fn an_agent_that_does_not_answer_leaves_no_old_tag() {
    let one = vec![model("go/a", None)];
    let mut lab = Lab::new(true, one.clone());
    lock(&lab.says.pays).insert("go/a".into(), plan().unwrap());
    lab.list(false).await;
    lab.rest().await;
    assert_eq!(lab.list(false).await.0, [plan()]);
    lab.changes();

    lab.says.is_silent.store(true, Ordering::SeqCst);
    lab.core.ask_who_pays(&fake(), true);
    lab.rest().await;
    assert_eq!(lab.asked(), 2);
    assert!(lab.was_changed());
    assert_eq!(lab.list(false).await.0, [None]);
    // Nor does it come back with the next list.
    lab.core.set_models(&fake(), one);
    assert_eq!(lab.list(false).await.0, [None]);

    // Another time without an answer is nothing new, and an answer counts.
    lab.core.ask_who_pays(&fake(), true);
    lab.rest().await;
    assert!(!lab.was_changed());
    lab.says.is_silent.store(false, Ordering::SeqCst);
    lab.core.ask_who_pays(&fake(), true);
    lab.rest().await;
    assert_eq!(lab.list(false).await.0, [plan()]);
}

/// What an agent said before somebody signed in doesn't stand after it, and what comes up while it is asked isn't lost.
#[tokio::test(flavor = "multi_thread")]
async fn a_sign_in_while_it_is_asked_is_asked_about_too() {
    let lab = Lab::new(true, vec![model("go/a", None)]);
    let (core, says) = (lab.core.clone(), lab.says.clone());
    lock(&lab.says.pays).insert("go/a".into(), key().unwrap());
    let runtime = tokio::runtime::Handle::current();
    *lock(&lab.says.meanwhile) = Some(Box::new(move || {
        lock(&says.pays).insert("go/a".into(), plan().unwrap());
        let _in = runtime.enter();
        core.forget_agent(&fake());
        core.set_models(&fake(), vec![model("go/a", None), model("new/b", None)]);
    }));
    lock(&lab.says.pays).insert("new/b".into(), key().unwrap());
    lab.list(false).await;
    lab.rest().await;
    let models = lab.core.known_models(&fake()).into_iter();
    let pays: Vec<_> = models.map(|m| m.pay).collect();
    assert_eq!(pays, [plan(), key()]);
    assert_eq!(lab.asked(), 2);
}
