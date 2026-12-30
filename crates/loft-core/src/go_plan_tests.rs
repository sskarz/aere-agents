// Changed for Aere Agents: new here.
//! How much of OpenCode's Go plan is used: when it is asked, how long that
//! counts, and which chats it counts for.

use super::*;
use crate::tests::{new_thread, thread_snapshot, wait_for};
use anyhow::Context as _;
use loft_harness::{AskPlan, HarnessEvent, SaysPlan, SessionCommand, SessionConfig, SessionHandle};
use loft_protocol::{ModelInfo, TurnStatus};
use serde_json::{Value, json};
use std::sync::atomic::AtomicUsize;

const GO: &str = "opencode-go/glm-5.3";
const BALANCE: &str = "opencode/glm-5.3";
const MINUTE: Duration = Duration::from_secs(60);

type Happens = Box<dyn FnOnce() + Send>;

/// What OpenCode's website would say, and what happened to its program.
#[derive(Default)]
struct Site {
    /// Percent used. `None`: it doesn't answer.
    used: Mutex<Option<f64>>,
    /// How often its program was started for the limits alone.
    apart: AtomicUsize,
    /// How often for what pays,
    pays: AtomicUsize,
    /// and was then asked for the limits too.
    along: AtomicUsize,
    running: AtomicUsize,
    /// While it is asked for the limits.
    meanwhile: Mutex<Option<Happens>>,
}

/// As long as its program runs.
struct Running(Arc<Site>);

impl Running {
    fn of(site: &Arc<Site>) -> Self {
        let others = site.running.fetch_add(1, Ordering::SeqCst);
        assert_eq!(others, 0, "a second program was started");
        Self(site.clone())
    }

    fn plan(self) -> anyhow::Result<Value> {
        let used = *lock(&self.0.used);
        if let Some(happens) = lock(&self.0.meanwhile).take() {
            happens();
        }
        let used = used.context("no internet")?;
        let window = |percent: f64| json!({"percent": percent, "limited": false, "resetsAt": loft_store::now_ms() + 3_600_000});
        let data =
            json!({"go": {"rolling": window(used), "weekly": window(1.0), "monthly": window(2.0)}});
        Ok(aere_limits::opencode::report(&data, true))
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.0.running.fetch_sub(1, Ordering::SeqCst);
    }
}

struct OpenCode {
    site: Arc<Site>,
    /// The model its sessions say they are on, where they do.
    says: Option<&'static str>,
}

impl Harness for OpenCode {
    fn id(&self) -> HarnessId {
        opencode()
    }

    fn capabilities(&self) -> loft_harness::Capabilities {
        Default::default()
    }

    fn pays_by_model(&self) -> bool {
        true
    }

    fn says_plan(&self, model: Option<&str>) -> SaysPlan {
        match model.is_some_and(aere_limits::opencode::is_on_go) {
            true => SaysPlan::Apart,
            false => SaysPlan::NotOf,
        }
    }

    fn plan_limits(
        &self,
        _env: &HashMap<String, String>,
        _binary: Option<PathBuf>,
    ) -> anyhow::Result<Option<Value>> {
        self.site.apart.fetch_add(1, Ordering::SeqCst);
        Running::of(&self.site).plan().map(Some)
    }

    fn say_who_pays(
        &self,
        _env: &HashMap<String, String>,
        _binary: Option<PathBuf>,
        _models: &mut [ModelInfo],
    ) -> anyhow::Result<Option<AskPlan>> {
        self.site.pays.fetch_add(1, Ordering::SeqCst);
        let running = Running::of(&self.site);
        Ok(Some(Box::new(move || {
            running.0.along.fetch_add(1, Ordering::SeqCst);
            running.plan()
        })))
    }

    fn open_session(&self, _cfg: SessionConfig) -> anyhow::Result<SessionHandle> {
        let (handle, mut ends) = SessionHandle::pair();
        let says = self.says;
        tokio::spawn(async move {
            ends.emit(HarnessEvent::SessionReady {
                native_session_id: "native".into(),
                model: says.map(Into::into),
                slash_commands: vec![],
                models: [GO, BALANCE].map(model).into(),
            });
            while let Some(command) = ends.commands.recv().await {
                match command {
                    SessionCommand::SetModel(asked)
                        if asked.as_ref().is_some_and(|m| m.contains("refused")) =>
                    {
                        let now = BALANCE.into();
                        ends.emit(HarnessEvent::StaysOnModel { asked, now });
                    }
                    SessionCommand::StartTurn(input) => {
                        ends.emit(HarnessEvent::TurnStarted);
                        if input.text.contains("too late") {
                            ends.emit(HarnessEvent::StaysOnModel {
                                asked: Some("opencode/another".into()),
                                now: BALANCE.into(),
                            });
                        }
                        ends.emit(HarnessEvent::TurnCompleted {
                            status: match input.text.contains("mistake") {
                                true => TurnStatus::Failed,
                                false => TurnStatus::Completed,
                            },
                            usage: None,
                            error: None,
                        });
                    }
                    SessionCommand::Limits { .. } => panic!("its sessions don't say it"),
                    SessionCommand::Shutdown => break,
                    _ => {}
                }
            }
        });
        Ok(handle)
    }
}

fn opencode() -> HarnessId {
    HarnessId(HarnessId::OPENCODE.into())
}

fn model(id: &str) -> ModelInfo {
    ModelInfo {
        id: id.into(),
        display_name: id.into(),
        group: id.split_once('/').map(|(of, _)| of.into()),
        ..Default::default()
    }
}

struct Lab {
    core: Arc<Core>,
    site: Arc<Site>,
    dir: tempfile::TempDir,
}

impl Lab {
    fn new(used: Option<f64>) -> Self {
        Self::saying(used, None)
    }

    fn saying(used: Option<f64>, says: Option<&'static str>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("program");
        std::fs::write(&program, "").unwrap();
        let site = Arc::new(Site::default());
        *lock(&site.used) = used;
        let mut options = CoreOptions::default();
        options.config.harness.opencode.path = program.to_string_lossy().into_owned();
        let agent = OpenCode {
            site: site.clone(),
            says,
        };
        let core = Core::new(
            Store::open(&dir.path().join("db.sqlite")).unwrap(),
            vec![Arc::new(loft_harness::fake::FakeHarness), Arc::new(agent)],
            options,
        );
        Self { core, site, dir }
    }

    fn uses(&self, used: impl Into<Option<f64>>) {
        *lock(&self.site.used) = used.into();
    }

    /// How often its program was started for the limits alone, and how often
    /// it was asked along with what pays.
    fn asked(&self) -> (usize, usize) {
        let of = |count: &AtomicUsize| count.load(Ordering::SeqCst);
        (of(&self.site.apart), of(&self.site.along))
    }

    async fn limits(&self, refresh: bool) -> CoreResult<f64> {
        let harness = opencode();
        let ask = Request::PlanLimits { harness, refresh };
        let Response::AgentInfo { info } = self.core.handle(ask).await? else {
            panic!()
        };
        let plan = aere_limits::opencode::go_plan(&info).unwrap();
        Ok(plan.windows[0].used)
    }

    async fn chat(&self, model: &str) -> ThreadId {
        let id = new_thread(&self.core, self.dir.path()).await.id;
        let ask = Request::SetThreadHarness {
            thread_id: id.clone(),
            harness: opencode(),
            model: Some(model.into()),
            effort: None,
        };
        self.core.handle(ask).await.unwrap();
        id
    }

    async fn picks(&self, id: &ThreadId, model: &str) {
        let ask = Request::SetModel {
            thread_id: id.clone(),
            model: Some(model.into()),
            agent: None,
        };
        self.core.handle(ask).await.unwrap();
    }

    /// A message, its turn, and the look at the plan after it.
    async fn says(&self, id: &ThreadId, text: &str) {
        let (looks, turns) = (
            self.core.plan_use.looks(),
            thread_snapshot(&self.core, id).1.len(),
        );
        let ask = Request::SendMessage {
            thread_id: id.clone(),
            text: text.into(),
            attachments: vec![],
        };
        self.core.handle(ask).await.unwrap();
        wait_for(&self.core, id, |_, all| {
            all.len() > turns && all.last().is_some_and(|turn| turn.status.is_terminal())
        })
        .await;
        self.until(|core| core.plan_use.looks() > looks).await;
        self.until(|core| !core.is_asking_who_pays()).await;
    }

    async fn until(&self, is_so: impl Fn(&Core) -> bool) {
        let end = std::time::Instant::now() + MINUTE;
        while !is_so(&self.core) {
            assert!(std::time::Instant::now() < end, "it never comes");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// Percent used, where the chat is told that its agent is nearly out.
    fn low(&self, id: &ThreadId) -> Option<u8> {
        thread_snapshot(&self.core, id).0.low?.used
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn one_answer_does_for_all_chats_for_three_minutes() {
    let lab = Lab::new(Some(42.0));
    let (one, other) = tokio::join!(lab.limits(false), lab.limits(false));
    assert_eq!((one.unwrap(), other.unwrap()), (42.0, 42.0));
    assert_eq!(lab.asked(), (1, 0));
    lab.uses(50.0);
    lab.core.plans_age(3 * MINUTE - Duration::from_secs(20));
    assert_eq!(lab.limits(false).await, Ok(42.0));
    lab.core.plans_age(Duration::from_secs(20));
    assert_eq!(lab.limits(false).await, Ok(50.0));
    assert_eq!(lab.asked(), (2, 0));
    // The page's own button asks at once.
    lab.uses(51.0);
    assert_eq!(lab.limits(true).await, Ok(51.0));
    assert_eq!(lab.asked(), (3, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn one_that_does_not_answer_is_left_alone_for_a_minute() {
    let lab = Lab::new(None);
    let chat = lab.chat(GO).await;
    lab.says(&chat, "one").await;
    let asked = lab.asked();
    assert_eq!(asked.0 + asked.1, 1);
    // Not for a card, nor for the next replies, whether they fail or not.
    assert!(lab.limits(false).await.is_err());
    lab.says(&chat, "two").await;
    lab.says(&chat, "a mistake").await;
    assert_eq!(lab.asked(), asked);
    lab.uses(10.0);
    lab.core.plans_age(MINUTE);
    lab.says(&chat, "three").await;
    assert_eq!(lab.limits(false).await, Ok(10.0));
    assert_eq!(lab.asked(), (asked.0 + 1, asked.1));

    // What it said before stands while it says nothing, but not for somebody
    // else's account.
    lab.uses(None);
    for _ in 0..2 {
        lab.core.plans_age(3 * MINUTE);
        assert_eq!(lab.limits(false).await, Ok(10.0));
    }
    assert_eq!(lab.asked(), (asked.0 + 3, asked.1));
    lab.core.forget_agent(&opencode());
    assert!(lab.limits(false).await.is_err());
    // Nor for ever.
    lab.uses(10.0);
    assert_eq!(lab.limits(true).await, Ok(10.0));
    lab.uses(None);
    assert_eq!(lab.limits(true).await, Ok(10.0));
    lab.core.plans_age(60 * MINUTE);
    assert!(lab.limits(false).await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chat_that_begins_on_go_has_them_from_the_program_that_says_what_pays() {
    for says in [None, Some(GO)] {
        let lab = Lab::saying(Some(42.0), says);
        let chat = lab.chat(GO).await;
        lab.says(&chat, "one").await;
        lab.says(&chat, "two").await;
        assert_eq!(lab.limits(false).await, Ok(42.0));
        // One program for all of it.
        assert_eq!(lab.site.pays.load(Ordering::SeqCst), 1);
        let (apart, along) = lab.asked();
        assert_eq!(apart + along, 1, "{apart} {along}");
        // Another one knows it by that, and leaves no question behind.
        let chat = lab.chat(GO).await;
        lab.says(&chat, "one").await;
        lab.core.plans_age(10 * MINUTE);
        assert!(!lab.core.plan_use.is_wanted(&opencode()));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chat_that_is_paid_otherwise_never_asks() {
    let lab = Lab::new(Some(97.0));
    let chat = lab.chat(BALANCE).await;
    lab.says(&chat, "one").await;
    lab.says(&chat, "a mistake").await;
    assert_eq!(lab.asked(), (0, 0));
    assert_eq!(lab.site.pays.load(Ordering::SeqCst), 1);
    // Nor do they count for it once they are known.
    assert_eq!(lab.limits(false).await, Ok(97.0));
    lab.says(&chat, "two").await;
    assert_eq!(lab.low(&chat), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chat_on_go_is_told_when_the_plan_is_nearly_out_until_it_moves_off() {
    let lab = Lab::new(Some(97.0));
    let chat = lab.chat(GO).await;
    lab.says(&chat, "one").await;
    assert_eq!(lab.low(&chat), Some(97));
    // It rests, and has another model: the plan is no longer its concern.
    lab.picks(&chat, BALANCE).await;
    assert_eq!(lab.low(&chat), None);
    let asked = lab.asked();
    lab.core.plans_age(10 * MINUTE);
    lab.says(&chat, "two").await;
    assert_eq!((lab.low(&chat), lab.asked()), (None, asked));
    lab.picks(&chat, GO).await;
    lab.says(&chat, "three").await;
    assert_eq!(lab.low(&chat), Some(97));
}

/// Else the chat would say that the plan pays for what the balance does.
#[tokio::test(flavor = "multi_thread")]
async fn a_chat_is_on_the_model_its_agent_stays_on() {
    let lab = Lab::new(Some(97.0));
    let chat = lab.chat(BALANCE).await;
    lab.says(&chat, "one").await;
    let on = || lab.core.load_thread(&chat).unwrap().model.unwrap();
    lab.picks(&chat, "opencode-go/refused").await;
    lab.until(|_| on() == BALANCE).await;
    lab.says(&chat, "two").await;
    let (_, turns, ..) = thread_snapshot(&lab.core, &chat);
    assert_eq!(turns.last().unwrap().model.as_deref(), Some(BALANCE));
    assert_eq!((lab.low(&chat), lab.asked()), (None, (0, 0)));
    // What it says of another pick than the last one is over.
    lab.picks(&chat, GO).await;
    lab.says(&chat, "too late").await;
    assert_eq!((on().as_str(), lab.low(&chat)), (GO, Some(97)));

    // A session that only starts on another one leaves the pick alone.
    let lab = Lab::saying(Some(97.0), Some(BALANCE));
    let chat = lab.chat(GO).await;
    lab.says(&chat, "one").await;
    let model = lab.core.load_thread(&chat).unwrap().model;
    assert_eq!((model.as_deref(), lab.low(&chat)), (Some(GO), None));
}

#[tokio::test(flavor = "multi_thread")]
async fn after_a_reply_that_failed_it_is_asked_afresh() {
    let lab = Lab::new(Some(60.0));
    let chat = lab.chat(GO).await;
    lab.says(&chat, "one").await;
    let (apart, _) = lab.asked();
    lab.uses(100.0);
    lab.says(&chat, "two").await;
    assert_eq!((lab.low(&chat), lab.asked().0), (None, apart));
    lab.says(&chat, "a mistake").await;
    assert_eq!((lab.low(&chat), lab.asked().0), (Some(100), apart + 1));

    // One that was asked before a reply failed is asked once more.
    lab.uses(20.0);
    let (core, site) = (lab.core.clone(), lab.site.clone());
    *lock(&lab.site.meanwhile) = Some(Box::new(move || {
        *lock(&site.used) = Some(99.0);
        core.plan_use.may_be_used_up(&opencode());
    }));
    assert_eq!(lab.limits(true).await, Ok(99.0));
    assert_eq!(lab.asked().0, apart + 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sign_in_or_out_ends_what_was_known() {
    let lab = Lab::new(Some(98.0));
    let chat = lab.chat(GO).await;
    lab.says(&chat, "one").await;
    let go = || lab.core.plan_use.fullest(&opencode(), Some(GO));
    assert_eq!(go().unwrap().used, 98.0);
    lab.core.forget_agent(&opencode());
    assert_eq!(go(), None);
    // The models are asked for again then, and that says it as well.
    let (apart, along) = lab.asked();
    lab.uses(5.0);
    lab.core.set_models(&opencode(), vec![model(GO)]);
    lab.until(|core| !core.is_asking_who_pays()).await;
    assert_eq!(go().unwrap().used, 5.0);
    assert_eq!(lab.limits(false).await, Ok(5.0));
    assert_eq!(lab.asked(), (apart, along + 1));

    // What was asked with the account before doesn't count, however often
    // that happens.
    let (core, site) = (lab.core.clone(), lab.site.clone());
    *lock(&lab.site.meanwhile) = Some(Box::new(move || {
        *lock(&site.used) = Some(33.0);
        core.forget_agent(&opencode());
    }));
    assert_eq!(lab.limits(true).await, Ok(33.0));
    assert_eq!(go().unwrap().used, 33.0);
}

/// Another agent is nearly out: OpenCode is asked only if it would go on with
/// a model of the plan.
#[tokio::test(flavor = "multi_thread")]
async fn as_the_next_agent_it_says_what_is_left_only_on_go() {
    for (usual, left, asked) in [(BALANCE, None, 0), (GO, Some(70.0), 1)] {
        let lab = Lab::new(Some(30.0));
        let thread = new_thread(&lab.core, lab.dir.path()).await;
        let is_default = true;
        let models = vec![ModelInfo {
            is_default,
            ..model(usual)
        }];
        lock(&lab.core.models).insert(HarnessId::OPENCODE.into(), models);
        let others = lab.core.others_left(&thread, false).await;
        let others: Vec<_> = others
            .iter()
            .map(|o| (o.harness.as_str(), o.left))
            .collect();
        assert_eq!(others, [(HarnessId::OPENCODE, left)]);
        assert_eq!(lab.asked(), (asked, 0));
    }
}
