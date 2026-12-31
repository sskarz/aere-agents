// Changed for Aere Agents.
//! Agents that run low, with stand-ins for Claude Code, Codex and the others:
//! what they say of their plans is written here, and what they are sent is
//! kept, in order.

use super::low_usage::MAX_IN_A_ROW;
use super::*;
use crate::tests::{new_thread, thread_snapshot, wait_for};
use crate::{CoreOptions, Way, lock};
use loft_harness::{Capabilities, Harness, LimitHit, Offered};
use loft_protocol::{LeftStage, LowUsage, ModeInfo, OtherAgent, Request, ThreadId, Told};
use loft_store::Store;
use serde_json::{Value, json};
use std::sync::Mutex;
use std::time::Duration;
use tokio::sync::{Notify, Semaphore};

type Log = Arc<Mutex<Vec<String>>>;

/// How an agent in a project is told to go on: not in the person's name.
const GOES_ON: &str = "From Aere (an update about this project's threads, not the person):\n\
                       Continue where you left off.";

/// An agent that answers every message at once. "limit" in it: its limit
/// ends the turn ("some limit": it doesn't say until when). "mistake": it
/// fails; "stopped": as if the person had stopped it. "background": it leaves
/// something running; "later": a job that ends with it. "wait": it ends the
/// turn when `go` says so.
struct StandIn {
    id: &'static str,
    /// Percent used; `None`: it doesn't say.
    used: Arc<Mutex<Option<f64>>>,
    log: Log,
    go: Arc<Notify>,
    /// The running session's, to end what is in the background.
    events: Arc<Mutex<Option<loft_harness::events::EventSender>>>,
    /// Answers only while there is a permit.
    door: Arc<Semaphore>,
    fails: Arc<Mutex<Option<Fails>>>,
    /// The project has something in store for it, without which it can't start.
    brought: Arc<Mutex<bool>>,
    /// The one all chats share.
    shared: std::thread::ThreadId,
}

/// What goes wrong with an agent, whatever it is told.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Fails {
    ToStart,
    /// It never takes the message.
    BeforeItBegins,
    /// It takes the message, and that's all.
    AtOnce,
    AfterAWord,
    /// Its modes don't fit, but for the one that only reads.
    ForItsMode,
    /// It opens the conversation until it is stopped.
    Opening,
    /// It has the message, and thinks until it is stopped.
    Thinking,
}

/// When every plan here resets.
fn reset() -> i64 {
    now_ms() / 1000 * 1000 + 3_600_000
}

/// Codex's form, which has no names of models.
fn report(used: f64) -> Value {
    json!({"rateLimits": {"rateLimits": {"primary": {"usedPercent": used, "resetsAt": reset() / 1000}}}})
}

impl StandIn {
    fn report(&self) -> Option<Value> {
        lock(&self.used).map(report)
    }
}

impl Harness for StandIn {
    fn id(&self) -> HarnessId {
        HarnessId(self.id.into())
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            compact: true,
            steer: true,
            ..Default::default()
        }
    }

    fn list_models(
        &self,
        _env: &HashMap<String, String>,
        _binary: Option<std::path::PathBuf>,
    ) -> anyhow::Result<Offered> {
        let mode = |id: &str| ModeInfo {
            id: Some(id.into()),
            level: loft_harness::modes::level(id),
            at_least: id == "build",
            ..Default::default()
        };
        let modes = match self.id {
            OPENCODE => vec![
                ModeInfo {
                    level: Some(PermissionMode::AskAll),
                    ..mode("build")
                },
                mode("plan"),
            ],
            _ => ["plan", "manual", "auto"].map(mode).into(),
        };
        Ok(Offered {
            models: Vec::new(),
            modes,
        })
    }

    fn plan_limits(
        &self,
        _env: &HashMap<String, String>,
        _binary: Option<std::path::PathBuf>,
    ) -> anyhow::Result<Option<Value>> {
        lock(&self.log).push(format!("{}: asked from outside", self.id));
        let open = self.door.acquire();
        drop(tokio::runtime::Handle::current().block_on(open)?);
        Ok(self.report())
    }

    fn project_files(
        &self,
        _cwd: &Path,
        _env: &HashMap<String, String>,
    ) -> Vec<loft_harness::Brought> {
        if std::thread::current().id() == self.shared {
            lock(&self.log).push(format!("{}: looked in everybody's way", self.id));
        }
        let hook = loft_harness::Brought {
            file: "a.json".into(),
            name: "hook".into(),
            what: "serve".into(),
            whole: Some("serve".into()),
            is_cut: false,
        };
        lock(&self.brought).then_some(hook).into_iter().collect()
    }

    fn leaves_out(&self, _brought: &[loft_harness::Brought]) -> bool {
        false
    }

    fn open_session(&self, cfg: SessionConfig) -> anyhow::Result<SessionHandle> {
        let reads_only = cfg.permission_mode == Some(PermissionMode::ReadOnly);
        let fails = lock(&self.fails).filter(|f| *f != Fails::ForItsMode || !reads_only);
        anyhow::ensure!(fails != Some(Fails::ToStart), "nobody is signed in");
        let (handle, mut ends) = SessionHandle::pair();
        let (id, log, go) = (self.id, self.log.clone(), self.go.clone());
        let (used, door) = (self.used.clone(), self.door.clone());
        let events = self.events.clone();
        *lock(&events) = Some(ends.events.clone());
        let mode = serde_json::to_value(cfg.permission_mode)?;
        if let Some(conversation) = &cfg.resume {
            lock(&log).push(format!("{id}: back in {conversation}"));
        }
        tokio::spawn(async move {
            ends.emit(HarnessEvent::SessionReady {
                native_session_id: format!("{id}'s"),
                model: None,
                slash_commands: vec![],
                models: vec![],
            });
            while let Some(cmd) = ends.commands.recv().await {
                match cmd {
                    SessionCommand::StartTurn(input) => {
                        let told = if input.handoff.is_some() {
                            ", told"
                        } else {
                            ""
                        };
                        let (text, files) = match input.text.split_once("\n\nAttached files") {
                            Some((text, _)) => (text, ", with a file"),
                            None => (input.text.as_str(), ""),
                        };
                        lock(&log).push(format!("{id} ({mode}{told}{files}): {text}"));
                        if fails == Some(Fails::Opening) {
                            continue;
                        }
                        ends.emit(HarnessEvent::TurnStarted);
                        if fails == Some(Fails::Thinking) {
                            continue;
                        }
                        if fails == Some(Fails::ForItsMode) {
                            ends.emit(HarnessEvent::NeedsMode);
                        }
                        if fails == Some(Fails::BeforeItBegins) {
                            ends.emit(HarnessEvent::Unsent);
                        }
                        if fails == Some(Fails::AfterAWord) {
                            ends.emit(HarnessEvent::ItemStarted {
                                native_id: "a word".into(),
                                body: ItemBody::AssistantMessage { text: "So".into() },
                                parent: None,
                            });
                        }
                        if fails.is_some() {
                            ends.emit(HarnessEvent::TurnCompleted {
                                status: TurnStatus::Failed,
                                usage: None,
                                error: Some("nobody is signed in".into()),
                            });
                            continue;
                        }
                        if input.text.contains("wait") || input.text == "/compact" {
                            go.notified().await;
                        }
                        if input.text.contains("background") {
                            ends.emit(HarnessEvent::BackgroundTasks(vec!["a build".into()]));
                        }
                        if input.text.contains("later") {
                            ends.emit(HarnessEvent::Holds(true));
                        }
                        let limit = input.text.contains("limit");
                        if limit {
                            ends.emit(HarnessEvent::LimitReached(LimitHit {
                                resets_at_ms: (!input.text.contains("some limit")).then(reset),
                            }));
                        }
                        ends.emit(HarnessEvent::TurnCompleted {
                            status: if limit || input.text.contains("mistake") {
                                TurnStatus::Failed
                            } else if input.text.contains("stopped") {
                                TurnStatus::Interrupted
                            } else {
                                TurnStatus::Completed
                            },
                            usage: None,
                            error: None,
                        });
                    }
                    SessionCommand::Interrupt => {
                        if fails == Some(Fails::Opening) {
                            ends.emit(HarnessEvent::Unsent);
                        }
                        ends.emit(HarnessEvent::TurnCompleted {
                            status: TurnStatus::Interrupted,
                            usage: None,
                            error: None,
                        });
                    }
                    SessionCommand::Limits { reply } => {
                        lock(&log).push(format!("{id}: asked"));
                        let (used, door) = (used.clone(), door.clone());
                        tokio::spawn(async move {
                            let _open = door.acquire().await;
                            let used = *lock(&used);
                            if let Some(used) = used {
                                let _ = reply.send(Ok(report(used)));
                            }
                        });
                    }
                    SessionCommand::Shutdown => {
                        lock(&log).push(format!("{id}: ended"));
                        // Whoever stopped it waits until nothing can come.
                        *lock(&events) = None;
                        break;
                    }
                    _ => {}
                }
            }
        });
        Ok(handle)
    }
}

struct Desk {
    core: Arc<Core>,
    thread: ThreadId,
    log: Log,
    go: Arc<Notify>,
    door: Arc<Semaphore>,
    used: HashMap<&'static str, Arc<Mutex<Option<f64>>>>,
    events: HashMap<&'static str, Arc<Mutex<Option<loft_harness::events::EventSender>>>>,
    fails: HashMap<&'static str, Arc<Mutex<Option<Fails>>>>,
    brought: HashMap<&'static str, Arc<Mutex<bool>>>,
    /// The engine as it is started, once more too.
    start: Box<dyn Fn() -> Arc<Core>>,
    _dir: tempfile::TempDir,
}

/// A thread of the first of `agents` (each with the percent it has used).
/// All are installed and signed in.
async fn desk(
    when_low: &str,
    agents: &[(&'static str, Option<f64>)],
    change: impl FnOnce(&mut loft_config::Config),
) -> Desk {
    desk_waiting(None, Duration::ZERO, when_low, agents, change).await
}

/// An agent that has had nothing to do for `rest` is ended.
async fn desk_resting(
    rest: Option<Duration>,
    when_low: &str,
    agents: &[(&'static str, Option<f64>)],
    change: impl FnOnce(&mut loft_config::Config),
) -> Desk {
    desk_waiting(rest, Duration::ZERO, when_low, agents, change).await
}

/// One that has to start again has `word_wait` to say what came of its work.
async fn desk_waiting(
    rest: Option<Duration>,
    word_wait: Duration,
    when_low: &str,
    agents: &[(&'static str, Option<f64>)],
    change: impl FnOnce(&mut loft_config::Config),
) -> Desk {
    desk_at(1, rest, word_wait, when_low, agents, change).await
}

/// What is tried again is so `speed` times as soon.
async fn desk_at(
    speed: u32,
    rest: Option<Duration>,
    word_wait: Duration,
    when_low: &str,
    agents: &[(&'static str, Option<f64>)],
    change: impl FnOnce(&mut loft_config::Config),
) -> Desk {
    let dir = tempfile::tempdir().unwrap();
    let program = dir.path().join("program");
    std::fs::write(&program, "").unwrap();
    let mut config = loft_config::Config::default();
    let path = program.to_string_lossy().into_owned();
    for agent in [
        &mut config.harness.claude,
        &mut config.harness.codex,
        &mut config.harness.opencode,
    ] {
        agent.path.clone_from(&path);
        agent.default_permission_mode = Some("harness-default".into());
    }
    config.harness.acp = vec![loft_config::CustomAcpConfig {
        id: OWN.into(),
        command: path,
        ..Default::default()
    }];
    config.threads.when_low = when_low.into();
    change(&mut config);
    let (log, go) = (Log::default(), Arc::new(Notify::new()));
    let door = Arc::new(Semaphore::new(1));
    let (mut used, mut events, mut fails) = (HashMap::new(), HashMap::new(), HashMap::new());
    let mut brought = HashMap::new();
    let mut harnesses: Vec<Arc<dyn Harness>> = vec![Arc::new(loft_harness::fake::FakeHarness)];
    for (id, percent) in agents {
        let stand_in = StandIn {
            id,
            used: Arc::new(Mutex::new(*percent)),
            log: log.clone(),
            go: go.clone(),
            events: Arc::default(),
            door: door.clone(),
            fails: Arc::default(),
            brought: Arc::default(),
            shared: std::thread::current().id(),
        };
        brought.insert(*id, stand_in.brought.clone());
        used.insert(*id, stand_in.used.clone());
        events.insert(*id, stand_in.events.clone());
        fails.insert(*id, stand_in.fails.clone());
        harnesses.push(Arc::new(stand_in));
    }
    let at = dir.path().to_owned();
    let home = at.to_string_lossy();
    let env = [
        ("ANTHROPIC_API_KEY", "none"),
        ("OPENAI_API_KEY", "none"),
        ("PATH", ""),
        ("HOME", &home),
        ("USERPROFILE", &home),
    ];
    let env: HashMap<String, String> = env.map(|(k, v)| (k.into(), v.into())).into();
    let start = move || {
        Core::new(
            Store::open(&at.join("db.sqlite")).unwrap(),
            harnesses.clone(),
            CoreOptions {
                flush_interval: Duration::from_millis(20),
                idle_timeout: rest,
                word_wait,
                inbox_speed: speed,
                config: config.clone(),
                env: Arc::new(env.clone()),
                attachments_dir: at.join("attachments"),
                secrets_dir: at.join("secrets"),
                ..Default::default()
            },
        )
    };
    let core = start();
    let folder = dir.path().join("folder");
    std::fs::create_dir(&folder).unwrap();
    let thread = new_thread(&core, &folder).await.id;
    let desk = Desk {
        core,
        thread,
        log,
        go,
        door,
        used,
        events,
        fails,
        brought,
        start: Box::new(start),
        _dir: dir,
    };
    desk.ask(Request::SetThreadHarness {
        thread_id: desk.thread.clone(),
        harness: HarnessId(agents[0].0.into()),
        model: None,
        effort: None,
    })
    .await
    .unwrap();
    desk
}

impl Desk {
    async fn ask(&self, request: Request) -> CoreResult<Response> {
        self.core.handle(request).await
    }

    async fn send(&self, text: &str) {
        self.send_with(text, vec![]).await;
    }

    async fn send_with(&self, text: &str, attachments: Vec<loft_protocol::Attachment>) {
        let (thread_id, text) = (self.thread.clone(), text.into());
        self.ask(Request::SendMessage {
            thread_id,
            text,
            attachments,
        })
        .await
        .unwrap();
    }

    async fn enqueue(&self, text: &str) {
        let (thread_id, text) = (self.thread.clone(), text.into());
        let attachments = vec![];
        self.ask(Request::Enqueue {
            thread_id,
            text,
            attachments,
            answers: None,
            reply: None,
        })
        .await
        .unwrap();
    }

    async fn mode(&self, mode: PermissionMode) {
        self.ask(Request::SetPermissionMode {
            thread_id: self.thread.clone(),
            mode: Some(mode),
            id: None,
            agent: None,
        })
        .await
        .unwrap();
    }

    /// By hand, as in the message box's list of models.
    async fn pick(&self, agent: &str) {
        self.try_pick(agent).await.unwrap();
    }

    async fn try_pick(&self, agent: &str) -> CoreResult<Response> {
        self.ask(Request::SetThreadHarness {
            thread_id: self.thread.clone(),
            harness: HarnessId(agent.into()),
            model: None,
            effort: None,
        })
        .await
    }

    /// The list that `agent` was picked in is closed.
    async fn picked(&self, agent: &str) {
        self.hand_off(Some(agent)).await.unwrap();
    }

    /// `n` times it was seen to the end how much is used.
    async fn looks(&self, n: usize) {
        self.until(|_, _| self.core.plan_use.looks() >= n).await;
    }

    /// The agents were sent or asked this.
    async fn heard(&self, line: &str) {
        self.until(|_, _| lock(&self.log).iter().any(|l| l == line))
            .await;
    }

    /// The messages the agents were sent since the last call.
    fn sent(&self) -> Vec<String> {
        (self.log().into_iter())
            .filter(|l| l.contains('('))
            .collect()
    }

    async fn hand_off(&self, to: Option<&str>) -> CoreResult<Response> {
        self.ask(Request::HandOff {
            thread_id: self.thread.clone(),
            to: to.map(|t| HarnessId(t.into())),
        })
        .await
    }

    async fn until(&self, there: impl Fn(&Thread, &[Turn]) -> bool) {
        wait_for(&self.core, &self.thread, |thread, turns| {
            assert!(turns.len() < 20, "the agents pass the chat around for ever");
            there(thread, turns)
        })
        .await;
    }

    async fn stop(&self) {
        let thread_id = self.thread.clone();
        self.ask(Request::Interrupt { thread_id }).await.unwrap();
    }

    /// The person's answer to what the thread asks.
    async fn answer(&self, decision: DecisionKind) {
        self.until(|t, _| t.status == ThreadStatus::WaitingApproval)
            .await;
        let asked = thread_snapshot(&self.core, &self.thread).3;
        let open = asked.iter().find(|r| r.status == RequestStatus::Open);
        self.ask(Request::RespondRequest {
            thread_id: self.thread.clone(),
            request_id: open.unwrap().id.clone(),
            decision,
            reply: None,
        })
        .await
        .unwrap();
    }

    fn brings(&self, agent: &str) {
        self.brings_if(agent, true);
    }

    fn brings_if(&self, agent: &str, it_does: bool) {
        *lock(&self.brought[agent]) = it_does;
    }

    /// The engine ends, whatever goes on, and is started again.
    fn restart(&mut self) {
        self.core = (self.start)();
        self.core.recover().unwrap();
        drop(self.core.spawn_limit_resumes());
        drop(self.core.spawn_projects());
    }

    /// The first agent has the chat back from `n` turns, as it was, and waits
    /// for its reset. Nobody goes on by themselves.
    async fn is_given_back(&self, n: usize) {
        self.until(|t, turns| {
            let ended = turns.iter().all(|t| t.status.is_terminal());
            t.harness.as_str() == CLAUDE && t.low.is_some() && turns.len() == n && ended
        })
        .await;
        self.until(|_, _| !self.core.is_busy()).await;
        let now = self.thread();
        assert!(now.limit.unwrap().resume);
        assert_eq!((now.left, now.status), (None, ThreadStatus::Idle));
        assert!(!now.low.unwrap().others.is_empty());
        assert_eq!(self.core.resume_due(reset() + 60_000), None);
        self.turns(n + 1).await;
        let last = self.sent().pop().unwrap();
        assert!(
            last.starts_with("claude (") && last.ends_with(CARRY_ON),
            "{last}"
        );
    }

    /// `n` turns are over.
    async fn turns(&self, n: usize) {
        self.until(|_, turns| turns.len() == n && turns[n - 1].status.is_terminal())
            .await;
    }

    fn thread(&self) -> Thread {
        thread_snapshot(&self.core, &self.thread).0
    }

    fn handoffs(&self) -> Vec<ItemBody> {
        let (_, _, items, _) = thread_snapshot(&self.core, &self.thread);
        let bodies = items.into_iter().map(|i| i.body);
        bodies
            .filter(|b| matches!(b, ItemBody::Handoff { .. }))
            .collect()
    }

    /// What the agents were sent and asked since the last call.
    fn log(&self) -> Vec<String> {
        std::mem::take(&mut *lock(&self.log))
    }

    fn uses(&self, agent: &str, percent: f64) {
        *lock(&self.used[agent]) = Some(percent);
        self.core.plan_use.forget();
    }

    fn fails(&self, agent: &str, how: Option<Fails>) {
        *lock(&self.fails[agent]) = how;
    }

    fn emit(&self, agent: &str, event: HarnessEvent) {
        let sender = lock(&self.events[agent]).clone();
        sender.unwrap().send(event);
    }
}

fn other(harness: &str, left: Option<u8>) -> OtherAgent {
    OtherAgent {
        harness: HarnessId(harness.into()),
        left,
    }
}

const CLAUDE: &str = HarnessId::CLAUDE;
const CODEX: &str = HarnessId::CODEX;
const OPENCODE: &str = HarnessId::OPENCODE;
/// One the person added.
const OWN: &str = "my-agent";

#[tokio::test]
async fn an_agent_that_runs_low_is_said_and_the_person_picks_who_goes_on() {
    let agents = [(CLAUDE, Some(96.4)), (OPENCODE, None), (CODEX, Some(28.0))];
    let d = desk("ask", &agents, |_| {}).await;
    d.send("draw the page").await;
    d.until(|t, _| t.low.is_some()).await;
    let low = d.thread().low.unwrap();
    assert_eq!(low.used, Some(96));
    assert!(low.resets_at_ms.is_some());
    assert!(!low.staying);
    // The one that doesn't say comes last, and says nothing.
    let others = [other(CODEX, Some(72)), other(OPENCODE, None)];
    assert_eq!(low.others, others);
    let same = |t: &Thread| t.harness.as_str() == CLAUDE;
    assert!(same(&d.thread()), "nothing happens before the answer");

    // Only one that was offered.
    let err = d.hand_off(Some("fake")).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::BadRequest);
    d.log();
    d.hand_off(Some(CODEX)).await.unwrap();
    let now = d.thread();
    assert_eq!((now.harness.as_str(), &now.low), (CODEX, &None));
    // Nobody hears anything before the person's next message.
    assert_eq!(d.handoffs(), []);
    d.send("on dark paper").await;
    d.turns(2).await;
    assert_eq!(d.sent(), [r#"codex ("ask-all", told): on dark paper"#]);
    let handoffs = d.handoffs();
    let [
        ItemBody::Handoff {
            told: Some(told),
            ran_low: false,
            carries_on: false,
            ..
        },
    ] = handoffs.as_slice()
    else {
        panic!("{handoffs:?}")
    };
    assert_eq!(told.asked, "draw the page");
    // Answered: there is nothing left to answer.
    let err = d.hand_off(None).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::Conflict);
}

#[tokio::test]
async fn an_agent_with_enough_left_is_never_mentioned() {
    let d = desk(
        "most_left",
        &[(CLAUDE, Some(94.9)), (CODEX, Some(0.0))],
        |_| {},
    )
    .await;
    d.send("one").await;
    d.looks(1).await;
    d.send("two").await;
    d.looks(2).await;
    let now = d.thread();
    assert_eq!((now.harness.as_str(), now.low), (CLAUDE, None));
    // The other agent isn't even asked, and its own only once, in the session
    // that runs.
    let sent = d.log();
    let turn = |text: &str| format!("claude (null): {text}");
    assert_eq!(sent, [&turn("one"), "claude: asked", &turn("two")]);
}

#[tokio::test]
async fn whoever_stays_is_not_asked_again_until_a_limit_stops_the_agent() {
    for by_message in [false, true] {
        let d = desk("ask", &[(CLAUDE, Some(97.0)), (CODEX, Some(10.0))], |_| {}).await;
        d.send("one").await;
        d.until(|t, _| t.low.is_some()).await;
        if !by_message {
            d.hand_off(None).await.unwrap();
        }
        d.send("two").await;
        d.turns(2).await;
        assert!(d.thread().low.unwrap().staying);
        d.log();
        d.core.plan_use.forget();
        d.send("three").await;
        d.turns(3).await;
        d.send("limit").await;
        d.until(|t, _| t.low.as_ref().is_some_and(|l| !l.staying))
            .await;
        // Between the two turns nobody was asked anything.
        let sent = d.log();
        assert_eq!(
            sent[..2],
            [r#"claude (null): three"#, r#"claude (null): limit"#]
        );
        let now = d.thread();
        assert!(now.limit.is_some());
        assert_eq!(now.low.unwrap().others, [other(CODEX, Some(90))]);
    }
}

#[tokio::test]
async fn the_one_with_the_most_left_goes_on_by_itself_if_the_setting_says_so() {
    let agents = [(CLAUDE, Some(96.0)), (OPENCODE, None), (CODEX, Some(28.0))];
    let d = desk("most_left", &agents, |_| {}).await;
    // Known from another thread: the message in line waits for the switch.
    d.core
        .plan_use
        .heard(&HarnessId(CLAUDE.into()), &report(96.0));
    d.send("wait").await;
    d.enqueue("next").await;
    d.go.notify_one();
    d.turns(2).await;
    let now = d.thread();
    assert_eq!((now.harness.as_str(), now.low), (CODEX, None));
    let turns = d.sent();
    assert_eq!(
        turns,
        ["claude (null): wait", r#"codex ("ask-all", told): next"#]
    );
    let handoffs = d.handoffs();
    assert!(
        matches!(
            handoffs.as_slice(),
            [ItemBody::Handoff {
                ran_low: true,
                carries_on: false,
                ..
            }]
        ),
        "{handoffs:?}"
    );
}

#[tokio::test]
async fn switched_with_nothing_in_line_the_new_agent_waits_for_a_message() {
    let d = desk(CODEX, &[(CLAUDE, Some(96.0)), (CODEX, Some(28.0))], |_| {}).await;
    d.send("one").await;
    d.until(|t, _| t.harness.as_str() == CODEX && t.ran_low)
        .await;
    let sent = d.log();
    assert!(!sent.iter().any(|l| l.contains("codex (")), "{sent:?}");
    // Going back takes it all away, and there it stays: the person said so.
    d.pick(CLAUDE).await;
    let now = d.thread();
    assert!(!now.ran_low && now.low.unwrap().staying);
    let looks = d.core.plan_use.looks();
    d.send("two").await;
    d.looks(looks + 1).await;
    assert_eq!(d.thread().harness.as_str(), CLAUDE);
}

#[tokio::test]
async fn a_turn_a_limit_ended_goes_on_with_the_new_agent_and_is_not_sent_again() {
    // By itself, and by the person's word.
    for by_itself in [true, false] {
        let when_low = if by_itself { "most_left" } else { "ask" };
        // What it says of its plan doesn't show the limit.
        let d = desk(
            when_low,
            &[(CLAUDE, Some(40.0)), (CODEX, Some(28.0))],
            |c| {
                c.threads.resume_at_reset = true;
            },
        )
        .await;
        d.send("wait for the limit").await;
        d.enqueue("then this").await;
        d.go.notify_one();
        if !by_itself {
            d.until(|t, _| t.low.is_some()).await;
            let now = d.thread();
            assert!(now.limit.is_some());
            assert_eq!(now.low.unwrap().others, [other(CODEX, Some(72))]);
            d.hand_off(Some(CODEX)).await.unwrap();
        }
        d.turns(3).await;
        let turns = d.sent();
        assert_eq!(
            turns,
            [
                "claude (null): wait for the limit".to_owned(),
                format!(r#"codex ("ask-all", told): {GOES_ON}"#),
                r#"codex ("ask-all"): then this"#.to_owned(),
            ]
        );
        let now = d.thread();
        assert_eq!((now.limit, now.low), (None, None));
        // Nor does it go on a second time at the reset.
        assert_eq!(d.core.resume_due(now_ms()), None);
        assert!(!d.core.plan_use.any_changing());
        let handoffs = d.handoffs();
        let [
            ItemBody::Handoff {
                ran_low,
                carries_on: true,
                ..
            },
        ] = handoffs.as_slice()
        else {
            panic!("{handoffs:?}")
        };
        assert_eq!(*ran_low, by_itself);
    }
}

#[tokio::test]
async fn the_new_agent_gets_the_old_ones_mode_never_its_own() {
    let agents = [(CLAUDE, Some(96.0)), (CODEX, Some(28.0))];
    let d = desk("most_left", &agents, |c| {
        c.harness.codex.default_permission_mode = Some("full-access".into());
        c.harness.claude.default_permission_mode = Some("read-only".into());
        c.harness.codex.default_model = "the-persons-model".into();
    })
    .await;
    d.send("one").await;
    d.until(|t, _| t.harness.as_str() == CODEX).await;
    let now = d.thread();
    assert_eq!(now.permission_mode, Some(PermissionMode::ReadOnly));
    assert_eq!(now.model.as_deref(), Some("the-persons-model"));
}

/// Where nobody picked a mode the new agent isn't left to itself either: it
/// goes on in what the old one had, or in nothing it could be freer in.
#[tokio::test]
async fn an_agent_is_not_left_to_itself_where_the_old_one_was() {
    let open = |t: &Thread| (t.permission_mode, t.mode_open);
    let auto = Some(PermissionMode::Auto);
    let by_default = |c: &mut loft_config::Config| {
        for agent in [
            &mut c.harness.claude,
            &mut c.harness.codex,
            &mut c.harness.opencode,
        ] {
            agent.default_permission_mode = Some("auto".into());
        }
    };
    let agents = [(CLAUDE, Some(96.0)), (CODEX, Some(28.0))];
    let d = desk("most_left", &agents, by_default).await;
    assert_eq!(open(&d.thread()), (auto, true));
    d.send("one").await;
    d.until(|t, _| t.harness.as_str() == CODEX).await;
    assert_eq!(open(&d.thread()), (auto, false));

    // OpenCode has nothing known to allow no more: nobody takes it unasked,
    // and picked by hand it is held to the mode it doesn't have.
    let agents = [(CLAUDE, Some(96.0)), (OPENCODE, Some(1.0))];
    let d = desk("most_left", &agents, by_default).await;
    d.send("one").await;
    d.until(|t, _| t.low.is_some()).await;
    assert_eq!(d.thread().harness.as_str(), CLAUDE);
    d.pick(OPENCODE).await;
    assert_eq!(open(&d.thread()), (auto, false));
    d.pick(CLAUDE).await;
    assert_eq!(open(&d.thread()), (auto, true));
}

/// An agent's own name for a mode stays with it.
#[tokio::test]
async fn the_name_of_a_mode_is_only_for_the_agent_that_has_it() {
    let agents = [(CLAUDE, Some(1.0)), (OPENCODE, Some(1.0))];
    let d = desk("ask", &agents, |_| {}).await;
    let manual = Request::SetPermissionMode {
        thread_id: d.thread.clone(),
        mode: None,
        id: Some("manual".into()),
        agent: None,
    };
    d.ask(manual).await.unwrap();
    d.send("one").await;
    d.turns(1).await;
    for (agent, name) in [(OPENCODE, None), (CLAUDE, Some("manual"))] {
        d.pick(agent).await;
        let now = d.thread();
        assert_eq!(now.permission_mode, Some(PermissionMode::AskAll));
        assert_eq!(now.mode_id.as_deref(), name, "{agent}");
    }
}

#[tokio::test]
async fn an_agent_that_may_not_keep_to_the_mode_is_not_taken_without_a_question() {
    // The second one's list has a mode that sounds right, and no more is known.
    for (agent, when_low) in [
        (OPENCODE, "most_left"),
        (OPENCODE, OPENCODE),
        (OWN, "most_left"),
        (OWN, OWN),
    ] {
        let agents = [(CLAUDE, Some(96.0)), (agent, Some(1.0))];
        let d = desk(when_low, &agents, |_| {}).await;
        d.send("one").await;
        d.until(|t, _| t.low.is_some()).await;
        let now = d.thread();
        assert_eq!(now.harness.as_str(), CLAUDE);
        assert_eq!(now.low.unwrap().others, [other(agent, Some(99))]);
    }
    let agents = [(CLAUDE, Some(96.0)), (OPENCODE, Some(1.0))];
    // Where nothing is asked about, there is nothing to keep to.
    let d = desk("most_left", &agents, |_| {}).await;
    d.mode(PermissionMode::FullAccess).await;
    d.send("one").await;
    d.until(|t, _| t.harness.as_str() == OPENCODE).await;
}

#[tokio::test]
async fn when_every_agent_is_low_the_chat_stays_and_says_so() {
    let agents = [(CLAUDE, Some(96.0)), (CODEX, Some(95.0))];
    let d = desk("most_left", &agents, |_| {}).await;
    d.send("one").await;
    d.until(|t, _| t.low.is_some()).await;
    let low = d.thread().low.unwrap();
    assert_eq!((low.used, low.others.len()), (Some(96), 0));
    // It stays with its agent as long as nobody has anything; then it goes.
    d.uses(CODEX, 3.0);
    d.send("two").await;
    d.until(|t, _| t.harness.as_str() == CODEX).await;
}

#[tokio::test]
async fn agents_whose_limits_stop_them_do_not_pass_a_chat_around() {
    // Both say they have plenty left, and stop at every message.
    struct Always(StandIn);
    impl Harness for Always {
        fn id(&self) -> HarnessId {
            self.0.id()
        }
        fn capabilities(&self) -> Capabilities {
            self.0.capabilities()
        }
        fn list_models(
            &self,
            env: &HashMap<String, String>,
            binary: Option<std::path::PathBuf>,
        ) -> anyhow::Result<Offered> {
            self.0.list_models(env, binary)
        }
        fn plan_limits(
            &self,
            env: &HashMap<String, String>,
            binary: Option<std::path::PathBuf>,
        ) -> anyhow::Result<Option<Value>> {
            self.0.plan_limits(env, binary)
        }
        fn open_session(&self, _cfg: SessionConfig) -> anyhow::Result<SessionHandle> {
            let (handle, mut ends) = SessionHandle::pair();
            let (id, log) = (self.0.id, self.0.log.clone());
            tokio::spawn(async move {
                while let Some(cmd) = ends.commands.recv().await {
                    match cmd {
                        SessionCommand::StartTurn(_) => {
                            lock(&log).push(format!("{id} ("));
                            ends.emit(HarnessEvent::TurnStarted);
                            // Over at once, so that neither counts as stopped.
                            let resets_at_ms = Some(1);
                            ends.emit(HarnessEvent::LimitReached(LimitHit { resets_at_ms }));
                            ends.emit(HarnessEvent::TurnCompleted {
                                status: TurnStatus::Failed,
                                usage: None,
                                error: None,
                            });
                        }
                        SessionCommand::Shutdown => break,
                        _ => {}
                    }
                }
            });
            Ok(handle)
        }
    }
    let d = desk("most_left", &[(CLAUDE, None)], |_| {}).await;
    let log = Log::default();
    let always = |id| -> Arc<dyn Harness> {
        Arc::new(Always(StandIn {
            id,
            used: Arc::new(Mutex::new(Some(1.0))),
            log: log.clone(),
            go: Arc::default(),
            events: Arc::default(),
            door: Arc::new(Semaphore::new(1)),
            fails: Arc::default(),
            brought: Arc::default(),
            shared: std::thread::current().id(),
        }))
    };
    let core = Core::new(
        Store::open_in_memory().unwrap(),
        vec![
            Arc::new(loft_harness::fake::FakeHarness),
            always(CLAUDE),
            always(CODEX),
        ],
        CoreOptions {
            config: d.core.config(),
            env: d.core.env(),
            ..Default::default()
        },
    );
    let d = Desk {
        thread: new_thread(&core, d._dir.path()).await.id,
        core,
        log,
        ..d
    };
    d.ask(Request::SetThreadHarness {
        thread_id: d.thread.clone(),
        harness: HarnessId(CLAUDE.into()),
        model: None,
        effort: None,
    })
    .await
    .unwrap();
    d.send("one").await;
    d.until(|t, _| t.low.is_some()).await;
    let turns = d.log().into_iter().filter(|l| l.ends_with('(')).count();
    assert_eq!(turns, 1 + usize::from(MAX_IN_A_ROW));
    assert_eq!(
        d.thread().low.unwrap().others.len(),
        1,
        "from here the person says"
    );
    // A word from them, here or on their phone, and it goes on as before.
    d.send("two").await;
    let all = 2 * (1 + usize::from(MAX_IN_A_ROW));
    d.until(|t, turns| turns.len() == all && t.low.is_some())
        .await;
    d.enqueue("three").await;
    let all = 3 * (1 + usize::from(MAX_IN_A_ROW));
    d.until(|t, turns| turns.len() == all && t.low.is_some())
        .await;
}

#[tokio::test]
async fn work_left_in_the_background_is_waited_for() {
    let d = desk(
        "most_left",
        &[(CLAUDE, Some(96.0)), (CODEX, Some(28.0))],
        |_| {},
    )
    .await;
    d.send("background").await;
    d.until(|t, _| t.low.is_some()).await;
    let now = d.thread();
    assert_eq!((now.harness.as_str(), now.waiting_on.len()), (CLAUDE, 1));
    // Not by the person's word either.
    let err = d.hand_off(Some(CODEX)).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::Conflict);
    d.emit(CLAUDE, HarnessEvent::BackgroundTasks(vec![]));
    d.until(|t, _| t.harness.as_str() == CODEX).await;
}

#[tokio::test]
async fn whoever_stays_does_so_whatever_the_setting() {
    let agents = [(CLAUDE, Some(96.0)), (CODEX, Some(28.0))];
    let d = desk("most_left", &agents, |_| {}).await;
    d.send("background").await;
    d.until(|t, _| t.low.is_some()).await;
    d.hand_off(None).await.unwrap();
    d.emit(CLAUDE, HarnessEvent::BackgroundTasks(vec![]));
    d.send("two").await;
    d.looks(2).await;
    let now = d.thread();
    assert_eq!(now.harness.as_str(), CLAUDE);
    assert!(now.waiting_on.is_empty() && now.low.unwrap().staying);
}

#[test]
fn whoever_stays_does_so_until_the_limit_resets() {
    let low = |staying, resets_at_ms| LowUsage {
        staying,
        resets_at_ms,
        ..LowUsage::default()
    };
    let stays = |low| low_usage::stays(&low, 1000);
    assert!(stays(low(true, Some(1001))) && stays(low(true, None)));
    assert!(!stays(low(true, Some(1000))));
    assert!(!stays(low(false, Some(1001))) && !stays(low(false, None)));
}

/// A message in line waits until it is known who gets it, and then goes.
#[tokio::test]
async fn a_message_in_line_is_never_left_behind() {
    for pick in [None, Some(CODEX)] {
        let agents = [(CLAUDE, Some(85.0)), (CODEX, Some(28.0))];
        let d = desk("most_left", &agents, |_| {}).await;
        let claude = HarnessId(CLAUDE.into());
        d.core.plan_use.heard(&claude, &report(85.0));
        d.core.plan_use.grow_old();
        let shut = d.door.clone().acquire_owned().await.unwrap();
        d.send("wait").await;
        d.enqueue("next").await;
        d.go.notify_one();
        d.heard("claude: asked").await;
        assert_eq!(d.sent(), ["claude (null): wait"]);
        assert!(d.core.is_busy());
        let to = if let Some(pick) = pick {
            // By hand meanwhile: what the look finds is moot.
            d.pick(pick).await;
            *lock(&d.used[CLAUDE]) = Some(99.0);
            d.turns(2).await;
            drop(shut);
            r#"codex ("ask-all", told): next"#
        } else {
            drop(shut);
            d.turns(2).await;
            "claude (null): next"
        };
        d.looks(2).await;
        assert_eq!(d.sent(), [to]);
        let now = d.thread();
        assert_eq!((now.low, now.ran_low), (None, false));
        assert_eq!(now.harness.as_str(), pick.unwrap_or(CLAUDE));
    }
}

/// Stop is Stop, also between two agents: neither goes on, and what is in line
/// stays there.
#[tokio::test]
async fn whoever_presses_stop_stops_a_switch_too() {
    let agents = [(CLAUDE, Some(85.0)), (CODEX, Some(28.0))];
    for text in ["limit", "wait"] {
        let d = desk("most_left", &agents, |_| {}).await;
        let claude = HarnessId(CLAUDE.into());
        d.core.plan_use.heard(&claude, &report(85.0));
        d.core.plan_use.grow_old();
        let shut = d.door.clone().acquire_owned().await.unwrap();
        let mut events = d.core.subscribe();
        d.send(text).await;
        let asked = if text == "wait" {
            d.enqueue("next").await;
            d.go.notify_one();
            "claude: asked"
        } else {
            "codex: asked from outside"
        };
        d.heard(asked).await;
        let status = || d.core.thread_outcome(&d.thread).unwrap()["status"].clone();
        assert_eq!(status(), "running");
        // Somebody else may go on: it isn't called failed yet.
        while let Ok(event) = events.try_recv() {
            if let crate::BusMsg::Event(event) = event
                && let loft_protocol::Event::ThreadUpdated { thread } = &event.event
            {
                assert_ne!(thread.status, ThreadStatus::Error);
            }
        }
        let thread_id = d.thread.clone();
        d.ask(Request::Interrupt { thread_id }).await.unwrap();
        d.until(|_, _| !d.core.is_busy()).await;
        drop(shut);
        d.looks(1).await;
        assert_eq!(status(), if text == "limit" { "error" } else { "idle" });
        assert_eq!(d.sent(), [format!("claude (null): {text}")]);
        assert_eq!(d.thread().harness.as_str(), CLAUDE);
        assert!(d.thread().stopped_at_ms.is_some());
    }
}

#[tokio::test]
async fn one_that_does_not_say_what_it_has_is_not_the_one_with_the_most() {
    let agents = [(CLAUDE, Some(96.0)), (OPENCODE, None)];
    let d = desk("most_left", &agents, |_| {}).await;
    d.mode(PermissionMode::FullAccess).await;
    d.send("one").await;
    d.until(|t, _| t.low.is_some()).await;
    let now = d.thread();
    assert_eq!(now.harness.as_str(), CLAUDE);
    assert_eq!(now.low.unwrap().others, [other(OPENCODE, None)]);
}

#[tokio::test]
async fn an_agent_a_limit_stopped_is_not_offered_until_it_works_again() {
    let agents = [(CLAUDE, Some(96.0)), (CODEX, Some(28.0))];
    let d = desk("ask", &agents, |_| {}).await;
    // In another thread. Its plan doesn't show it.
    let codex = HarnessId(CODEX.into());
    d.core.plan_use.stopped(&codex, None);
    d.send("one").await;
    d.until(|t, _| t.low.is_some()).await;
    assert_eq!(d.thread().low.unwrap().others, []);
    d.core.plan_use.works(&codex);
    d.send("two").await;
    d.until(|t, _| t.low.as_ref().is_some_and(|l| !l.others.is_empty()))
        .await;
}

/// A chat with work in the background keeps its session when another key pays
/// from now on, and is on the old account until that is done.
#[tokio::test]
async fn what_still_runs_on_the_old_account_does_not_count_for_the_new_one() {
    let d = desk("ask", &[(CLAUDE, Some(40.0))], |_| {}).await;
    let claude = HarnessId(CLAUDE.into());
    let said = |line: &str| lock(&d.log).iter().filter(|l| *l == line).count();
    let used = || d.core.plan_use.fullest(&claude, None).map(|l| l.used);
    // Its answer is on its way meanwhile.
    let shut = d.door.acquire().await.unwrap();
    d.send("background").await;
    d.heard("claude: asked").await;
    d.core.other_key(&claude).await;
    drop(shut);
    d.looks(1).await;
    assert_eq!(used(), None);
    // It isn't asked again, and its limit is none of the new key's.
    d.send("limit").await;
    d.looks(2).await;
    assert_eq!(said("claude: ended"), 0);
    assert!(!d.core.plan_use.is_stopped(&claude));
    assert_eq!((said("claude: asked"), used()), (1, None));
    // The next session is on the key.
    d.emit(CLAUDE, HarnessEvent::BackgroundTasks(vec![]));
    d.heard("claude: ended").await;
    d.send("two").await;
    d.looks(3).await;
    assert_eq!((said("claude: asked"), used()), (2, Some(40.0)));
}

/// By hand it is the same as by itself: no more freedom, and what the old one
/// was cut off in goes on at once, whatever cut it off.
#[tokio::test]
async fn an_agent_picked_by_hand_goes_on_where_the_old_one_was_cut_off() {
    for (text, at_limit) in [("limit", true), ("a mistake", false), ("stopped", false)] {
        let agents = [(CLAUDE, Some(40.0)), (CODEX, Some(28.0))];
        let d = desk("ask", &agents, |c| {
            c.harness.codex.default_permission_mode = Some("full-access".into());
        })
        .await;
        d.send(text).await;
        d.turns(1).await;
        d.pick(CODEX).await;
        // Its model is still being picked.
        assert_eq!(d.sent(), [format!("claude (null): {text}")]);
        d.picked(CODEX).await;
        // Closed twice is closed once.
        d.picked(CODEX).await;
        d.turns(2).await;
        d.until(|_, _| !d.core.is_busy()).await;
        assert_eq!(d.sent(), [format!(r#"codex ("ask-all", told): {GOES_ON}"#)]);
        let handoffs = d.handoffs();
        assert!(
            matches!(
                handoffs.as_slice(),
                [ItemBody::Handoff { ran_low: false, carries_on: true, after_limit, .. }]
                    if *after_limit == at_limit
            ),
            "{handoffs:?}"
        );
    }
}

#[tokio::test]
async fn an_agent_picked_by_hand_waits_where_nothing_was_cut_off() {
    // A command was for the old one alone.
    for text in ["one", "/compact a mistake"] {
        let agents = [(CLAUDE, Some(40.0)), (CODEX, Some(28.0))];
        let d = desk("ask", &agents, |_| {}).await;
        d.send(text).await;
        d.turns(1).await;
        d.pick(CODEX).await;
        d.picked(CODEX).await;
        d.send("two").await;
        d.turns(2).await;
        let sent = d.sent();
        assert_eq!(sent.len(), 2, "{sent:?}");
        assert!(sent[1].starts_with("codex") && sent[1].ends_with(": two"));
        let handoffs = d.handoffs();
        assert!(
            !matches!(
                handoffs[0],
                ItemBody::Handoff {
                    carries_on: true,
                    ..
                }
            ),
            "{handoffs:?}"
        );
    }
}

/// Before anyone has worked, the way back leads to where it was.
#[tokio::test]
async fn going_back_leaves_everything_as_it_was() {
    let agents = [(CLAUDE, Some(40.0)), (CODEX, Some(28.0)), (OPENCODE, None)];
    let d = desk("ask", &agents, |c| c.threads.resume_at_reset = true).await;
    d.send("limit").await;
    d.until(|t, _| t.low.is_some()).await;
    let before = d.thread();
    assert!(before.limit.unwrap().resume);
    for other in [CODEX, OPENCODE] {
        d.pick(other).await;
        let now = d.thread();
        assert_eq!(now.permission_mode, Some(PermissionMode::AskAll));
        assert_eq!((now.limit, d.core.resume_due(now_ms())), (None, None));
    }
    d.pick(CLAUDE).await;
    d.picked(CLAUDE).await;
    let now = d.thread();
    assert_eq!(now.permission_mode, before.permission_mode);
    assert_eq!(now.limit, before.limit);
    assert!(!d.core.is_busy());
    assert_eq!(d.handoffs(), []);
    assert_eq!(d.sent(), ["claude (null): limit"]);
    // It still goes on at the reset, in its own conversation.
    assert_eq!(d.core.resume_due(reset() + 60_000), None);
    d.turns(2).await;
    assert_eq!(d.sent(), [format!("claude (null): {GOES_ON}")]);
}

/// What the person changes after going back counts the next time they do.
#[tokio::test]
async fn going_back_twice_leads_to_what_it_was_last() {
    let agents = [(CLAUDE, Some(40.0)), (CODEX, Some(28.0))];
    let d = desk("ask", &agents, |c| c.threads.resume_at_reset = true).await;
    d.send("limit").await;
    d.until(|t, _| t.low.is_some()).await;
    d.pick(CODEX).await;
    d.mode(PermissionMode::ReadOnly).await;
    d.pick(CLAUDE).await;
    assert_eq!(d.thread().permission_mode, Some(PermissionMode::ReadOnly));
    d.mode(PermissionMode::AcceptEdits).await;
    let thread_id = d.thread.clone();
    d.ask(Request::ResumeAtReset {
        thread_id,
        on: false,
    })
    .await
    .unwrap();
    d.pick(CODEX).await;
    d.pick(CLAUDE).await;
    let now = d.thread();
    assert_eq!(now.permission_mode, Some(PermissionMode::AcceptEdits));
    assert!(!now.limit.unwrap().resume);
    assert_eq!(d.core.resume_due(reset() + 60_000), None);
    assert!(!d.core.is_busy());
}

/// Nor does a fork, which has a conversation and no turn yet, get more
/// freedom with another agent.
#[tokio::test]
async fn a_fork_keeps_its_mode_with_another_agent() {
    let mut d = desk("ask", &[(CLAUDE, Some(1.0)), (CODEX, Some(1.0))], |c| {
        c.harness.codex.default_permission_mode = Some("full-access".into());
    })
    .await;
    d.mode(PermissionMode::ReadOnly).await;
    d.send("one").await;
    d.turns(1).await;
    let fork = Request::ForkThread {
        thread_id: d.thread.clone(),
        harness: None,
        share_workspace: true,
        at_turn: None,
    };
    let Response::Forked { thread, .. } = d.ask(fork).await.unwrap() else {
        panic!()
    };
    d.thread = thread.id;
    d.pick(CODEX).await;
    assert_eq!(d.thread().permission_mode, Some(PermissionMode::ReadOnly));
}

/// Once an agent has worked, by itself too, there is no going back to how it
/// was before.
#[tokio::test]
async fn an_agent_that_worked_by_itself_counts() {
    let agents = [(CLAUDE, Some(40.0)), (CODEX, Some(28.0))];
    let d = desk("ask", &agents, |c| c.threads.resume_at_reset = true).await;
    d.pick(CODEX).await;
    d.send("one").await;
    d.turns(1).await;
    d.pick(CLAUDE).await;
    d.send("limit").await;
    d.until(|t, _| t.low.is_some()).await;
    d.pick(CODEX).await;
    // Its status is asked for, which starts it, and it goes on with a goal.
    let kind = loft_protocol::AgentInfoKind::Status;
    let thread_id = d.thread.clone();
    let _ = d.ask(Request::AgentInfo { thread_id, kind }).await;
    d.emit(CODEX, HarnessEvent::TurnStarted);
    d.emit(
        CODEX,
        HarnessEvent::TurnCompleted {
            status: TurnStatus::Completed,
            usage: None,
            error: None,
        },
    );
    d.turns(3).await;
    d.pick(CLAUDE).await;
    assert_eq!(d.thread().limit, None);
    assert_eq!(d.core.resume_due(reset() + 60_000), None);
}

/// A mode picked meanwhile is the thread's, also for the agent before.
#[tokio::test]
async fn going_back_keeps_a_mode_picked_since() {
    let d = desk("ask", &[(CLAUDE, Some(1.0)), (CODEX, Some(1.0))], |_| {}).await;
    d.mode(PermissionMode::FullAccess).await;
    d.send("one").await;
    d.turns(1).await;
    d.pick(CODEX).await;
    d.mode(PermissionMode::ReadOnly).await;
    d.pick(CLAUDE).await;
    assert_eq!(d.thread().permission_mode, Some(PermissionMode::ReadOnly));
}

/// An agent that waits for its reset has nothing to do and is ended. It comes
/// back for it, in the same conversation.
#[tokio::test]
async fn a_chat_whose_agent_was_ended_still_goes_on_at_the_reset() {
    let soon = Some(Duration::from_millis(1));
    let agents = [(CLAUDE, Some(40.0)), (CODEX, Some(28.0))];
    for by_itself in [false, true] {
        // Asked, or with nobody the setting could mean.
        let when_low = if by_itself { OPENCODE } else { "ask" };
        let d = desk_resting(soon, when_low, &agents, |c| {
            c.threads.resume_at_reset = true;
        })
        .await;
        d.send("limit").await;
        d.heard("claude: ended").await;
        d.until(|t, _| t.low.is_some()).await;
        assert!(!d.core.is_busy());
        d.log();
        assert_eq!(d.core.resume_due(reset() + 60_000), None);
        d.turns(2).await;
        let sent = d.log();
        let carry_on = format!("claude (null): {GOES_ON}");
        assert_eq!(sent[..2], ["claude: back in claude's", &carry_on]);
        assert_eq!(d.thread().limit, None);
    }
}

#[tokio::test]
async fn another_agent_goes_on_for_one_that_was_ended() {
    let soon = Some(Duration::from_millis(1));
    let agents = [(CLAUDE, Some(40.0)), (CODEX, Some(28.0))];
    for when_low in ["ask", "most_left"] {
        let d = desk_resting(soon, when_low, &agents, |_| {}).await;
        // It is still being looked up who goes on when the agent is ended.
        let shut = d.door.clone().acquire_owned().await.unwrap();
        d.send("limit").await;
        d.heard("codex: asked from outside").await;
        d.heard("claude: ended").await;
        assert_eq!(d.core.is_busy(), when_low == "most_left");
        drop(shut);
        if when_low == "ask" {
            d.until(|t, _| t.low.is_some()).await;
            d.hand_off(Some(CODEX)).await.unwrap();
        }
        d.turns(2).await;
        let carry_on = format!(r#"codex ("ask-all", told): {GOES_ON}"#);
        // Who is ended next is the new one, and it comes back too.
        d.heard("codex: ended").await;
        assert_eq!(d.sent(), ["claude (null): limit", &carry_on]);
        d.send("two").await;
        d.heard("codex: back in codex's").await;
        d.turns(3).await;
        assert_eq!(d.sent(), [r#"codex ("ask-all"): two"#]);
    }
}

/// It is the old one's chat again, with its mode and its wait for the reset,
/// and the person says what now.
#[tokio::test]
async fn an_agent_that_cannot_begin_gives_the_chat_back() {
    let agents = [(CLAUDE, Some(40.0)), (CODEX, Some(28.0)), (OPENCODE, None)];
    for how in [Fails::ToStart, Fails::AtOnce] {
        for when_low in ["most_left", "ask"] {
            let d = desk(when_low, &agents, |c| c.threads.resume_at_reset = true).await;
            d.mode(PermissionMode::Auto).await;
            d.fails(CODEX, Some(how));
            d.send("limit").await;
            if when_low == "ask" {
                d.until(|t, _| t.low.is_some()).await;
                d.hand_off(Some(CODEX)).await.unwrap();
            }
            let turns = if how == Fails::ToStart { 1 } else { 2 };
            let is_back = |t: &Thread| t.harness.as_str() == CLAUDE && t.low.is_some();
            let said = || {
                let (_, _, items, _) = thread_snapshot(&d.core, &d.thread);
                let mut texts = items.into_iter().filter_map(|i| match i.body {
                    ItemBody::Error { text } | ItemBody::Notice { text, .. } => Some(text),
                    _ => None,
                });
                texts.any(|t| t.contains("nobody is signed in"))
            };
            d.until(|t, all| all.len() == turns && is_back(t) && said())
                .await;
            d.until(|_, _| !d.core.is_busy()).await;
            let now = d.thread();
            assert_eq!(now.permission_mode, Some(PermissionMode::Auto));
            assert!(now.limit.unwrap().resume);
            // Nobody was tried after it, and nothing goes on by itself.
            let low = now.low.unwrap();
            assert!(!low.staying);
            assert_eq!(low.others, [other(CODEX, Some(72)), other(OPENCODE, None)]);
            d.sent();

            // The same one, once it can: with all of the conversation.
            d.fails(CODEX, None);
            d.hand_off(Some(CODEX)).await.unwrap();
            d.turns(turns + 1).await;
            assert_eq!(d.sent(), [format!(r#"codex ("ask-all", told): {GOES_ON}"#)]);
        }
    }
}

/// Who had the chat back goes on at the reset, as if nobody had tried.
#[tokio::test]
async fn a_chat_that_was_given_back_goes_on_at_the_reset() {
    let agents = [(CLAUDE, Some(40.0)), (CODEX, Some(28.0))];
    let d = desk("most_left", &agents, |c| c.threads.resume_at_reset = true).await;
    d.fails(CODEX, Some(Fails::AtOnce));
    d.send("limit").await;
    d.until(|t, turns| turns.len() == 2 && t.harness.as_str() == CLAUDE && t.low.is_some())
        .await;
    // Another one picked and left again changes nothing.
    d.pick(CODEX).await;
    d.pick(CLAUDE).await;
    d.picked(CLAUDE).await;
    assert!(!d.core.is_busy());
    d.sent();
    assert_eq!(d.core.resume_due(reset() + 60_000), None);
    d.turns(3).await;
    let sent = d.sent();
    assert!(sent[0].starts_with("claude (null") && sent[0].ends_with(CARRY_ON));
    assert_eq!((sent.len(), d.thread().limit), (1, None));
}

/// What agents outside the project wrote stays in line for the one that has the chat back, and for one that only needs a mode. Where there
/// is none it is gone, and nobody goes on with what the person heard wasn't sent.
#[tokio::test]
async fn what_came_from_outside_waits_for_who_goes_on() {
    let agents = [(CLAUDE, Some(40.0)), (OPENCODE, None)];
    let writes = |d: &Desk, text: &str| {
        let message = Outgoing {
            from: Some(MessageFrom::OtherChat {
                thread: ThreadId("another".into()),
                title: "Taxes".into(),
            }),
            ..Outgoing::typed(text.into(), vec![])
        };
        let (core, thread) = (d.core.clone(), d.thread.clone());
        async move {
            let deliver = |reply| ThreadCmd::Deliver {
                message,
                room: Room::Queue(5),
                step: None,
                reply,
            };
            core.thread_call(&thread, deliver).await.unwrap();
        }
    };
    for (how, who) in [
        (Fails::BeforeItBegins, CLAUDE),
        (Fails::ForItsMode, OPENCODE),
    ] {
        let d = desk("ask", &agents, |c| c.threads.resume_at_reset = true).await;
        d.fails(OPENCODE, Some(how));
        d.send("wait limit").await;
        writes(&d, "From outside").await;
        d.go.notify_one();
        d.until(|t, _| t.low.is_some()).await;
        d.hand_off(Some(OPENCODE)).await.unwrap();
        d.until(|t, turns| turns.len() == 2 && t.harness.as_str() == who)
            .await;
        d.until(|_, _| !d.core.is_busy()).await;
        assert_eq!(d.queue(), [("From outside".to_owned(), false)], "{who}");
    }
    let d = desk("ask", &agents, |_| {}).await;
    d.fails(CLAUDE, Some(Fails::BeforeItBegins));
    writes(&d, "From outside").await;
    d.turns(1).await;
    let mut other = d.thread();
    other.harness = HarnessId(OPENCODE.into());
    assert!(!d.core.was_cut_off(&other).unwrap());
    // The person's own is gone on with.
    d.send("Look").await;
    d.turns(2).await;
    assert!(d.core.was_cut_off(&other).unwrap());
    // Also when something was lost after it.
    writes(&d, "From outside").await;
    d.turns(3).await;
    assert!(d.core.was_cut_off(&other).unwrap());
}

/// Its work is in the chat: the old one doesn't get it back for a mistake.
#[tokio::test]
async fn an_agent_that_has_begun_keeps_the_chat() {
    let agents = [(CLAUDE, Some(40.0)), (CODEX, Some(28.0))];
    let d = desk("most_left", &agents, |_| {}).await;
    d.fails(CODEX, Some(Fails::AfterAWord));
    d.send("limit").await;
    d.turns(2).await;
    d.looks(2).await;
    let now = d.thread();
    assert_eq!((now.harness.as_str(), now.limit), (CODEX, None));
}

/// A command that a limit ended was for that agent alone.
#[tokio::test]
async fn a_command_a_limit_ended_is_not_gone_on_with() {
    for when_low in ["most_left", "ask"] {
        let agents = [(CLAUDE, Some(40.0)), (CODEX, Some(28.0))];
        let d = desk(when_low, &agents, |_| {}).await;
        d.send("one").await;
        d.turns(1).await;
        d.send("/compact limit").await;
        if when_low == "ask" {
            d.until(|t, _| t.low.is_some()).await;
            d.hand_off(Some(CODEX)).await.unwrap();
        }
        d.until(|t, _| t.harness.as_str() == CODEX).await;
        d.until(|_, _| !d.core.is_busy()).await;
        d.sent();
        d.send("two").await;
        d.turns(3).await;
        assert_eq!(d.sent(), [r#"codex ("ask-all", told): two"#]);
    }
}

/// A phone puts every message in line: that is a word from the person too.
#[tokio::test]
async fn a_message_put_in_line_is_an_answer() {
    let agents = [(CLAUDE, Some(96.0)), (CODEX, Some(28.0))];
    let d = desk("ask", &agents, |_| {}).await;
    d.send("one").await;
    d.until(|t, _| t.low.is_some()).await;
    d.enqueue("wait").await;
    assert!(d.thread().low.unwrap().staying);
    d.go.notify_one();
    d.turns(2).await;

    // Also behind another one, while an automation's turn runs.
    let d = desk("ask", &agents, |_| {}).await;
    d.send("one").await;
    d.until(|t, _| t.low.is_some()).await;
    let wait = Outgoing::typed("wait".into(), vec![]);
    let sent = d.core.send_in(&d.thread, wait, Way::Scheduled);
    sent.await.unwrap();
    assert!(!d.thread().low.unwrap().staying);
    d.enqueue("two").await;
    assert!(d.thread().low.unwrap().staying);
    d.go.notify_one();
    d.turns(3).await;
}

/// A job for later would end with the agent: only the person says so.
#[tokio::test]
async fn what_an_agent_still_has_open_does_not_end_without_a_question() {
    let agents = [(CLAUDE, Some(96.0)), (CODEX, Some(28.0))];
    let d = desk("most_left", &agents, |_| {}).await;
    d.send("later").await;
    d.until(|t, _| t.low.is_some()).await;
    let now = d.thread();
    assert_eq!(now.harness.as_str(), CLAUDE);
    assert_eq!(now.low.unwrap().others, [other(CODEX, Some(72))]);
    d.hand_off(Some(CODEX)).await.unwrap();
    assert_eq!(d.thread().harness.as_str(), CODEX);
}

/// What the person stopped goes on by their word, not by their setting.
#[tokio::test]
async fn a_stopped_turn_does_not_go_on_by_itself() {
    let agents = [(CLAUDE, Some(96.0)), (CODEX, Some(28.0))];
    let d = desk("most_left", &agents, |_| {}).await;
    d.send("stopped").await;
    d.until(|t, _| t.harness.as_str() == CODEX).await;
    d.send("two").await;
    d.turns(2).await;
    let two = r#"codex ("ask-all", told): two"#;
    assert_eq!(d.sent(), ["claude (null): stopped", two]);

    let d = desk("ask", &agents, |_| {}).await;
    d.send("stopped").await;
    d.until(|t, _| t.low.is_some()).await;
    d.hand_off(Some(CODEX)).await.unwrap();
    d.turns(2).await;
    assert_eq!(d.sent().len(), 2);
}

/// It may be a limit of a minute: nothing goes to another agent for that
/// without a question.
#[tokio::test]
async fn a_limit_with_no_end_is_asked_about() {
    let agents = [(CLAUDE, Some(40.0)), (CODEX, Some(28.0))];
    let d = desk("most_left", &agents, |_| {}).await;
    d.send("some limit").await;
    d.until(|t, _| t.low.is_some()).await;
    let now = d.thread();
    assert_eq!(now.harness.as_str(), CLAUDE);
    assert_eq!(now.low.unwrap().others, [other(CODEX, Some(72))]);
}

#[tokio::test]
async fn what_was_attached_goes_along_and_nobody_takes_it_for_over() {
    let agents = [(CLAUDE, Some(40.0)), (CODEX, Some(28.0))];
    let d = desk("most_left", &agents, |_| {}).await;
    let shut = d.door.clone().acquire_owned().await.unwrap();
    let notes = loft_protocol::Attachment {
        name: "notes.txt".into(),
        mime: "text/plain".into(),
        data: b"three pages".to_vec().into(),
        path: None,
    };
    d.send_with("limit", vec![notes]).await;
    d.heard("codex: asked from outside").await;
    // The agent that started this thread waits on, and so does an update.
    let status = |d: &Desk| d.core.thread_outcome(&d.thread).unwrap()["status"].clone();
    assert_eq!(status(&d), "running");
    assert!(d.core.is_busy());
    drop(shut);
    d.turns(2).await;
    let carry_on = format!(r#"codex ("ask-all", told, with a file): {GOES_ON}"#);
    assert_eq!(d.sent(), ["claude (null, with a file): limit", &carry_on]);
    d.until(|_, _| status(&d) == "idle" && !d.core.is_busy())
        .await;
}

#[tokio::test]
async fn another_model_is_another_question() {
    let agents = [(CLAUDE, Some(96.0)), (CODEX, Some(28.0))];
    let d = desk("ask", &agents, |_| {}).await;
    d.send("one").await;
    d.until(|t, _| t.low.is_some()).await;
    let thread_id = d.thread.clone();
    let model = Some("another".into());
    d.ask(Request::SetModel {
        thread_id,
        model,
        agent: None,
    })
    .await
    .unwrap();
    assert_eq!(d.thread().low, None);
}

#[tokio::test]
async fn an_automations_message_is_no_word_from_the_person() {
    for by_person in [true, false] {
        let agents = [(CLAUDE, Some(96.0)), (CODEX, Some(28.0))];
        let d = desk("ask", &agents, |_| {}).await;
        d.send("one").await;
        d.until(|t, _| t.low.is_some()).await;
        let wait = Outgoing::typed("wait".into(), vec![]);
        let way = if by_person { Way::Send } else { Way::Scheduled };
        let sent = d.core.send_in(&d.thread, wait, way);
        sent.await.unwrap();
        assert_eq!(d.thread().low.unwrap().staying, by_person);
        d.go.notify_one();
    }
}

#[test]
fn the_new_agent_never_gets_more_freedom() {
    use PermissionMode::{AcceptEdits, AskAll, Auto, FullAccess, ReadOnly};
    // These mean the same to every agent that is taken without a question.
    for mode in [ReadOnly, AskAll, FullAccess] {
        for own in [ReadOnly, AskAll, FullAccess] {
            assert_eq!(low_usage::mode_there(mode, own), mode);
        }
    }
    for (mode, own, there) in [
        (AcceptEdits, AskAll, AskAll),
        (AcceptEdits, AcceptEdits, AcceptEdits),
        (AcceptEdits, Auto, AcceptEdits),
        (Auto, ReadOnly, AskAll),
        (Auto, AcceptEdits, AskAll),
        (Auto, Auto, Auto),
        (Auto, FullAccess, Auto),
    ] {
        assert_eq!(low_usage::mode_there(mode, own), there, "{mode:?} {own:?}");
    }
}

#[tokio::test]
async fn only_agents_that_can_go_on_are_offered() {
    // Codex is switched off, OpenCode isn't there, and the stand-in for
    // tests is never one.
    let agents = [
        (CLAUDE, Some(96.0)),
        (CODEX, Some(1.0)),
        (OPENCODE, Some(1.0)),
    ];
    let d = desk("ask", &agents, |c| {
        c.harness.codex.enabled = false;
        c.harness.opencode.path = "/nowhere/opencode".into();
    })
    .await;
    d.send("one").await;
    d.until(|t, _| t.low.is_some()).await;
    let low = LowUsage {
        others: Vec::new(),
        ..d.thread().low.unwrap()
    };
    assert_eq!(d.thread().low, Some(low));
    let sent = d.log();
    assert!(!sent.iter().any(|l| l.contains("outside")), "{sent:?}");
}

/// A yes was given to the agent that asked, not to the one after it.
#[tokio::test]
async fn a_yes_to_the_old_agent_is_none_to_the_new_one() {
    let d = desk("ask", &[(CLAUDE, Some(96.0)), (CODEX, Some(28.0))], |_| {}).await;
    d.core
        .allow_site_for_test(&d.thread, "https://example.com/");
    assert!(
        d.core
            .site_allowed_for_test(&d.thread, "https://example.com/")
    );
    d.send("one").await;
    d.until(|t, _| t.low.is_some()).await;
    assert!(
        d.core
            .site_allowed_for_test(&d.thread, "https://example.com/")
    );
    d.hand_off(Some(CODEX)).await.unwrap();
    assert!(
        !d.core
            .site_allowed_for_test(&d.thread, "https://example.com/")
    );
}

#[test]
fn what_the_new_agent_is_told_fits_a_few_lines() {
    let item = |body: ItemBody| Item {
        id: ItemId::new(),
        thread_id: ThreadId::new(),
        turn_id: None,
        ordinal: 0,
        status: ItemStatus::Completed,
        body,
        updated_at_ms: 0,
        parent_id: None,
        started_at_ms: None,
    };
    let asked = |text: &str| {
        item(ItemBody::UserMessage {
            text: text.into(),
            attachments: vec![],
            from: None,
        })
    };
    let news = |text: &str| {
        item(ItemBody::UserMessage {
            text: text.into(),
            attachments: vec![],
            from: Some(MessageFrom::Updates {
                folds_answer: false,
            }),
        })
    };
    let said = |text: &str| item(ItemBody::AssistantMessage { text: text.into() });
    let told = |items: &[Item]| low_usage::told(items.iter());
    let items = [
        asked("/usage"),
        asked("  Draw\nthree   pages "),
        said("Two are done."),
        asked("One on dark paper"),
        said(" "),
        asked(CARRY_ON),
        news("Thread 2 is done."),
    ];
    let expected = Told {
        asked: "Draw three pages".into(),
        last: "One on dark paper".into(),
        got_to: "Two are done.".into(),
    };
    assert_eq!(told(&items), expected);
    assert_eq!(told(&[]), Told::default());
    let list =
        said("## Layouts\n**Two** are ready:\n\n- One wide - with a story\n- A shelf\n\nBye #2");
    assert_eq!(
        told(&[list]).got_to,
        "Layouts Two are ready: One wide - with a story · A shelf Bye #2"
    );
    let long = told(&[asked(&"é".repeat(100_000)), asked(&"word ".repeat(100_000))]);
    assert_eq!(long.asked.chars().count(), 241);
    assert_eq!(long.last.chars().count(), 241);
}

/// It isn't broken: it is to go on, and does once the person has picked a mode
/// it has. Until then they can also go back.
#[tokio::test]
async fn an_agent_without_the_mode_waits_for_another() {
    let agents = [(CLAUDE, Some(40.0)), (OPENCODE, None)];
    let mut d = desk("ask", &agents, |c| c.threads.resume_at_reset = true).await;
    d.fails(OPENCODE, Some(Fails::ForItsMode));
    d.send("limit").await;
    d.until(|t, _| t.low.is_some()).await;
    let waits = |t: &Thread, turns: &[Turn], n: usize| {
        let stage = t.left.as_ref().map(|left| left.stage);
        turns.len() == n && stage == Some(LeftStage::NeedsMode)
    };
    d.hand_off(Some(OPENCODE)).await.unwrap();
    d.until(|t, turns| waits(t, turns, 2)).await;
    assert_eq!(d.thread().harness.as_str(), OPENCODE);
    d.pick(CLAUDE).await;
    assert!(d.thread().limit.unwrap().resume);

    d.pick(OPENCODE).await;
    d.picked(OPENCODE).await;
    d.until(|t, turns| waits(t, turns, 3)).await;
    // One it refuses too.
    d.mode(PermissionMode::AskAll).await;
    d.until(|t, turns| waits(t, turns, 4)).await;
    // That is still so when the engine was ended.
    d.restart();
    d.fails(OPENCODE, None);
    d.sent();
    d.mode(PermissionMode::ReadOnly).await;
    d.turns(5).await;
    assert_eq!(
        d.sent(),
        [format!(r#"opencode ("read-only", told): {GOES_ON}"#)]
    );
    let now = d.thread();
    assert_eq!((now.harness.as_str(), now.left), (OPENCODE, None));
}

/// They write instead of picking another, and it still can't: nothing is lost.
#[tokio::test]
async fn writing_is_no_mode_for_an_agent_without_one() {
    let agents = [(CLAUDE, Some(40.0)), (OPENCODE, None)];
    for goes_back in [true, false] {
        let d = desk("ask", &agents, |c| c.threads.resume_at_reset = true).await;
        d.fails(OPENCODE, Some(Fails::ForItsMode));
        d.send("limit").await;
        d.until(|t, _| t.low.is_some()).await;
        d.hand_off(Some(OPENCODE)).await.unwrap();
        d.turns(2).await;
        d.send("please go on").await;
        d.turns(3).await;
        let stage = d.thread().left.map(|left| left.stage);
        assert_eq!(stage, Some(LeftStage::NeedsMode));
        d.sent();
        if goes_back {
            d.pick(CLAUDE).await;
            assert!(d.thread().limit.unwrap().resume);
            continue;
        }
        d.fails(OPENCODE, None);
        d.mode(PermissionMode::ReadOnly).await;
        d.turns(4).await;
        let goes_on = format!(r#"opencode ("read-only", told): {GOES_ON}"#);
        assert_eq!(d.sent(), [goes_on]);
        assert_eq!(d.thread().left, None);
    }
    // Once it has worked there is no way back.
    let d = desk("ask", &agents, |c| c.threads.resume_at_reset = true).await;
    d.fails(OPENCODE, Some(Fails::ForItsMode));
    d.send("limit").await;
    d.until(|t, _| t.low.is_some()).await;
    d.hand_off(Some(OPENCODE)).await.unwrap();
    d.turns(2).await;
    d.fails(OPENCODE, None);
    d.send("please go on").await;
    d.turns(3).await;
    assert_eq!(d.thread().left, None);
}

/// A message of the person's that can't go out in the picked mode isn't sent by
/// itself when they pick another.
#[tokio::test]
async fn only_what_was_cut_off_goes_on_with_the_pick() {
    let d = desk("ask", &[(OPENCODE, None)], |_| {}).await;
    d.fails(OPENCODE, Some(Fails::ForItsMode));
    d.send("one").await;
    d.turns(1).await;
    d.mode(PermissionMode::ReadOnly).await;
    d.send("two").await;
    d.turns(2).await;
    assert_eq!(d.sent(), ["opencode (null): one", "opencode (null): two"]);
}

/// Stopped before it has begun, whichever way, it leaves the chat to the one it
/// was to go on for.
#[tokio::test]
async fn an_agent_stopped_as_it_starts_gives_the_chat_back() {
    let agents = [(CLAUDE, Some(40.0)), (CODEX, Some(28.0))];
    for how in ["deny", "deny and stop", "stop", "stop, opening"] {
        for when_low in ["most_left", "ask"] {
            let d = desk(when_low, &agents, |c| c.threads.resume_at_reset = true).await;
            match how {
                "stop, opening" => d.fails(CODEX, Some(Fails::Opening)),
                _ => d.brings(CODEX),
            }
            d.send("limit").await;
            if when_low == "ask" {
                d.until(|t, _| t.low.is_some()).await;
                d.hand_off(Some(CODEX)).await.unwrap();
            }
            d.until(|_, turns| turns.len() == 2).await;
            match how {
                "deny" => d.answer(DecisionKind::Deny).await,
                "deny and stop" => d.answer(DecisionKind::DenyAndStop).await,
                "stop" => {
                    d.until(|t, _| t.status == ThreadStatus::WaitingApproval)
                        .await;
                    d.stop().await;
                }
                _ => {
                    let told = format!(r#"codex ("ask-all", told): {GOES_ON}"#);
                    d.heard(&told).await;
                    d.stop().await;
                }
            }
            d.is_given_back(2).await;
        }
    }
}

/// Once it has begun, a stop is a stop.
#[tokio::test]
async fn an_agent_stopped_while_it_works_keeps_the_chat() {
    let agents = [(CLAUDE, Some(40.0)), (CODEX, Some(28.0))];
    let d = desk("most_left", &agents, |_| {}).await;
    d.fails(CODEX, Some(Fails::Thinking));
    d.send("limit").await;
    let began = |t: &Thread| t.left.as_ref().map(|l| l.stage) == Some(LeftStage::Began);
    d.until(|t, _| began(t)).await;
    d.stop().await;
    d.turns(2).await;
    d.looks(2).await;
    let now = d.thread();
    assert_eq!(
        (now.harness.as_str(), now.limit, now.left),
        (CODEX, None, None)
    );
}

/// The way back is kept with the chat.
#[tokio::test]
async fn an_agent_that_starts_as_the_engine_ends_gives_the_chat_back() {
    let agents = [(CLAUDE, Some(40.0)), (CODEX, Some(28.0))];
    for how in [None, Some(Fails::Opening), Some(Fails::Thinking)] {
        let mut d = desk("most_left", &agents, |c| c.threads.resume_at_reset = true).await;
        d.fails(CODEX, how);
        d.brings_if(CODEX, how.is_none());
        d.send("limit").await;
        match how {
            None => {
                d.until(|t, _| t.status == ThreadStatus::WaitingApproval)
                    .await
            }
            Some(Fails::Opening) => {
                let told = format!(r#"codex ("ask-all", told): {GOES_ON}"#);
                d.heard(&told).await;
            }
            _ => {
                d.until(|t, _| t.left.as_ref().is_some_and(|l| l.stage == LeftStage::Began))
                    .await;
            }
        }
        d.restart();
        d.is_given_back(2).await;
    }
}

/// Nor before its first message was even made.
#[tokio::test]
async fn an_agent_that_was_to_start_as_the_engine_ends_gives_the_chat_back() {
    let agents = [(CLAUDE, Some(40.0)), (CODEX, Some(28.0))];
    let mut d = desk("ask", &agents, |c| c.threads.resume_at_reset = true).await;
    d.send("limit").await;
    d.until(|t, _| t.low.is_some()).await;
    d.pick(CODEX).await;
    let mut thread = d.thread();
    thread.left.as_mut().unwrap().stage = LeftStage::Starts;
    d.core
        .commit(vec![Event::ThreadUpdated { thread }])
        .unwrap();
    d.restart();
    d.is_given_back(1).await;
}

/// It may go on by itself then, and the person has picked for another.
#[tokio::test]
async fn a_chat_is_given_back_with_the_lower_of_both_modes() {
    use PermissionMode::{AskAll, Auto, FullAccess, ReadOnly};
    let agents = [(CLAUDE, Some(40.0)), (CODEX, Some(28.0))];
    for (had, picked, then) in [
        (Some(Auto), FullAccess, Some(Auto)),
        (Some(Auto), ReadOnly, Some(ReadOnly)),
        (None, FullAccess, None),
        (None, ReadOnly, Some(ReadOnly)),
        (None, Auto, Some(AskAll)),
    ] {
        let d = desk("ask", &agents, |c| c.threads.resume_at_reset = true).await;
        if let Some(had) = had {
            d.mode(had).await;
        }
        d.fails(CODEX, Some(Fails::Opening));
        d.send("limit").await;
        d.until(|t, _| t.low.is_some()).await;
        d.hand_off(Some(CODEX)).await.unwrap();
        d.until(|_, _| lock(&d.log).iter().any(|l| l.starts_with("codex (")))
            .await;
        d.mode(picked).await;
        d.stop().await;
        d.until(|t, _| t.harness.as_str() == CLAUDE).await;
        assert_eq!(d.thread().permission_mode, then, "{had:?}, {picked:?}");
        d.is_given_back(2).await;
    }
}

/// Looking through a project's folders can take a while.
#[tokio::test]
async fn a_takeover_is_in_nobodys_way() {
    let agents = [(CLAUDE, Some(40.0)), (CODEX, Some(28.0))];
    let d = desk("most_left", &agents, |_| {}).await;
    d.send("limit").await;
    d.turns(2).await;
    let log = d.log();
    assert!(
        !log.iter().any(|l| l.contains("in everybody's way")),
        "{log:?}"
    );
}

/// Longer than any test takes.
const NEVER: Duration = Duration::from_secs(3600);

/// The agent leaves full access, in which nobody was asked what it started
/// with. How it is with work of its own in the background:
impl Desk {
    /// Claude says that it is in another mode than full access.
    async fn leaves_full_access(&self) {
        let mode = |level| loft_harness::modes::Picked {
            level: Some(level),
            ..Default::default()
        };
        let asked = mode(PermissionMode::FullAccess);
        let now = mode(PermissionMode::AskAll);
        self.emit(CLAUDE, HarnessEvent::InMode { asked, now });
        self.until(|t, _| t.permission_mode == Some(PermissionMode::AskAll))
            .await;
    }

    /// It does so once `text` has been done in it, and works on something.
    async fn starts_again_after(&self, text: &str) {
        self.brings(CLAUDE);
        self.mode(PermissionMode::FullAccess).await;
        self.send(text).await;
        self.turns(1).await;
        assert_eq!(self.thread().waiting_on, ["a build"]);
        self.leaves_full_access().await;
        self.until(|t, _| t.starts_again).await;
    }

    /// It leaves full access in the middle of a turn, with `next` in line.
    async fn starts_again_after_a_turn(&self, next: &[&str]) {
        self.brings(CLAUDE);
        self.mode(PermissionMode::FullAccess).await;
        self.send("wait for the background").await;
        self.heard(r#"claude ("full-access"): wait for the background"#)
            .await;
        self.leaves_full_access().await;
        for text in next {
            self.enqueue(text).await;
        }
        self.go.notify_one();
        self.until(|t, _| t.starts_again).await;
    }

    fn works_on(&self, work: &[&str]) {
        let work = work.iter().map(|&w| w.to_owned()).collect();
        self.emit(CLAUDE, HarnessEvent::BackgroundTasks(work));
    }

    /// A turn of its own begins, the `n`th.
    async fn begins(&self, n: usize) {
        self.emit(CLAUDE, HarnessEvent::TurnStarted);
        self.until(|_, turns| turns.len() == n).await;
    }

    async fn ends(&self, n: usize) {
        self.ends_as(n, TurnStatus::Completed).await;
    }

    async fn ends_as(&self, n: usize, status: TurnStatus) {
        self.completes(status);
        self.turns(n).await;
    }

    fn completes(&self, status: TurnStatus) {
        let ended = HarnessEvent::TurnCompleted {
            status,
            usage: None,
            error: None,
        };
        self.emit(CLAUDE, ended);
    }

    /// Whoever has answered this is done with all that came before.
    async fn is_through(&self) {
        let ask = Request::SetModel {
            thread_id: self.thread.clone(),
            model: None,
            agent: None,
        };
        self.ask(ask).await.unwrap();
    }

    async fn is_refused(&self, text: &str) {
        let send = Request::SendMessage {
            thread_id: self.thread.clone(),
            text: text.into(),
            attachments: vec![],
        };
        let refused = self.ask(send).await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::Conflict);
    }

    fn has_ended(&self) -> bool {
        lock(&self.log).iter().any(|l| l == "claude: ended")
    }

    /// What the thread says of an agent that had to start again.
    fn said(&self) -> Vec<String> {
        let (_, _, items, _) = thread_snapshot(&self.core, &self.thread);
        let said = items.into_iter().filter_map(|i| match i.body {
            ItemBody::Notice { text, .. } => Some(text),
            _ => None,
        });
        said.filter(|t| t.contains("start again") || t.contains("process ended"))
            .collect()
    }
}

/// What it left running ends with its process. It gets no message meanwhile,
/// and is ended when that is done, or by the person's word.
#[tokio::test]
async fn an_agent_that_leaves_full_access_is_ended_once_nothing_runs() {
    for (in_a_turn, is_stopped) in [(false, false), (true, false), (true, true)] {
        let d = desk("ask", &[(CLAUDE, Some(1.0))], |_| {}).await;
        if in_a_turn {
            // Before it left anything running.
            let next: &[&str] = if is_stopped { &["next"] } else { &[] };
            d.starts_again_after_a_turn(next).await;
        } else {
            d.starts_again_after("background").await;
        }
        d.is_refused("two").await;
        assert_eq!(d.thread().waiting_on, ["a build"]);
        assert!(!d.has_ended());
        d.log();
        if is_stopped {
            d.stop().await;
        } else {
            d.works_on(&[]);
        }
        d.heard("claude: ended").await;
        d.send("two").await;
        d.answer(DecisionKind::AllowOnce).await;
        d.turns(if is_stopped { 3 } else { 2 }).await;
        let sent = d.sent();
        assert!(sent[0].ends_with("two"));
        if is_stopped {
            // What was in line stayed there.
            assert!(sent[1].ends_with(": next"));
        }
        // It said nothing of the build any more. The next one is told.
        let how = if is_stopped {
            "ended with it: “a build”"
        } else {
            "may not have said how this ended: “a build”"
        };
        let said = d.said();
        assert!(said.len() == 1 && said[0].contains(how), "{said:?}");
        assert!(sent[0].contains(how), "{sent:?}");
    }
}

/// Claude Code begins a turn by itself when its work is done.
#[tokio::test]
async fn an_agent_says_what_came_of_its_work_before_it_starts_again() {
    for heard_in_a_turn in [false, true] {
        let agents = [(CLAUDE, Some(1.0)), (CODEX, Some(1.0))];
        let d = desk_waiting(None, NEVER, "ask", &agents, |_| {}).await;
        d.starts_again_after("background").await;
        let mut n = 1;
        if heard_in_a_turn {
            // It may say it in this one, or in another after it.
            n += 1;
            d.begins(n).await;
            d.works_on(&[]);
            d.ends(n).await;
        } else {
            d.works_on(&[]);
        }
        d.until(|t, _| t.starts_again && t.waiting_on.is_empty())
            .await;
        assert!(d.thread().is_waiting() && !d.has_ended());
        d.is_refused("two").await;
        n += 1;
        d.begins(n).await;
        assert!(!d.has_ended());
        // What it starts now isn't waited for.
        d.works_on(&["a test"]);
        d.ends(n).await;
        d.heard("claude: ended").await;
        d.until(|t, _| !t.starts_again && t.waiting_on.is_empty())
            .await;
        let said = d.said();
        assert!(said.len() == 1 && !said[0].contains("a build"), "{said:?}");
        assert!(said[0].contains("ended with it: “a test”"), "{said:?}");
    }
}

/// Who picks another agent by hand doesn't wait for that.
#[tokio::test]
async fn an_agent_picked_by_hand_takes_over_from_one_that_starts_again() {
    let agents = [(CLAUDE, Some(1.0)), (CODEX, Some(1.0))];
    let d = desk_waiting(None, NEVER, "ask", &agents, |_| {}).await;
    d.starts_again_after("background").await;
    d.works_on(&[]);
    d.until(|t, _| t.starts_again && t.waiting_on.is_empty())
        .await;
    assert!(!d.has_ended());
    let pick = Request::SetThreadHarness {
        thread_id: d.thread.clone(),
        harness: HarnessId(CODEX.into()),
        model: None,
        effort: None,
    };
    d.ask(pick).await.unwrap();
    d.heard("claude: ended").await;
    let thread = d.thread();
    assert_eq!(thread.harness.as_str(), CODEX);
    assert!(!thread.starts_again);
}

/// It could go on for ever in turns of its own, each with new work.
#[tokio::test]
async fn an_agent_that_starts_again_is_not_waited_for_for_ever() {
    let d = desk_waiting(None, NEVER, "ask", &[(CLAUDE, Some(1.0))], |_| {}).await;
    d.starts_again_after("background").await;
    for n in 2..5 {
        d.begins(n).await;
        d.works_on(&["a build", &format!("job {n}")]);
        d.ends(n).await;
        d.is_through().await;
        assert!(!d.has_ended(), "the build runs");
    }
    d.begins(5).await;
    d.works_on(&["job 5"]);
    d.ends(5).await;
    d.begins(6).await;
    d.works_on(&["job 6", "a build"]);
    d.ends(6).await;
    d.heard("claude: ended").await;
    let said = d.said();
    assert!(
        said.len() == 1 && said[0].contains("ended with it: “job 6”, “a build”"),
        "{said:?}"
    );
}

/// A turn cut short says nothing of the work: that must not pass for its word.
#[tokio::test]
async fn an_agent_that_could_not_say_it_is_not_taken_to_have() {
    for how in ["fails", "is stopped", "dies", "ran out in the turn"] {
        let d = desk_waiting(None, NEVER, "ask", &[(CLAUDE, Some(1.0))], |_| {}).await;
        d.starts_again_after("background").await;
        match how {
            "fails" => {
                d.works_on(&[]);
                d.begins(2).await;
                d.ends_as(2, TurnStatus::Failed).await;
            }
            "is stopped" => {
                d.begins(2).await;
                d.works_on(&[]);
                d.is_through().await;
                d.stop().await;
            }
            "dies" => {
                d.works_on(&[]);
                let gone = HarnessEvent::Exited {
                    code: Some(1),
                    stderr_tail: String::new(),
                };
                d.emit(CLAUDE, gone);
            }
            // Longer than it had to begin it.
            _ => {
                d.begins(2).await;
                d.works_on(&[]);
                d.ends(2).await;
                assert!(!d.has_ended());
                d.stop().await;
            }
        }
        let rests = match how {
            "fails" => ThreadStatus::Error,
            _ => ThreadStatus::Idle,
        };
        d.until(|t, _| !t.is_waiting() && t.status == rests).await;
        d.is_through().await;
        let said = d.said();
        let unsaid = "It may not have said how this ended: “a build”.";
        assert!(
            said.len() == 1 && said[0].contains(unsaid),
            "{how}: {said:?}"
        );
        d.log();
        d.send("two").await;
        d.answer(DecisionKind::AllowOnce).await;
        d.until(|_, _| lock(&d.log).iter().any(|l| l.ends_with("two")))
            .await;
        let sent = d.sent();
        assert!(sent[0].contains(unsaid), "{how}: {sent:?}");
    }
}

/// It had begun, and may take as long as it likes.
#[tokio::test]
async fn an_agent_that_says_what_came_of_its_work_is_not_cut_short() {
    // It has no time at all to begin another turn, but this one runs.
    let d = desk("ask", &[(CLAUDE, Some(1.0))], |_| {}).await;
    d.starts_again_after("background").await;
    d.begins(2).await;
    d.works_on(&[]);
    d.is_through().await;
    assert!(!d.has_ended());
    // Nor does it get anything new to do in it.
    let steer = Request::Steer {
        thread_id: d.thread.clone(),
        text: "and this".into(),
        attachments: vec![],
        reply: None,
    };
    assert_eq!(d.ask(steer).await.unwrap_err().code, ErrorCode::Conflict);
    d.ends(2).await;
    d.heard("claude: ended").await;
}

/// Nothing takes the thread for one at rest, nor ends the agent for another
/// setting before it has said it.
#[tokio::test]
async fn an_agent_is_waited_for_whatever_else_is_picked() {
    let d = desk_waiting(None, NEVER, "ask", &[(CLAUDE, Some(1.0))], |_| {}).await;
    d.starts_again_after("background").await;
    for work in [&["a build"][..], &[]] {
        d.works_on(work);
        d.is_through().await;
        assert!(d.core.is_busy());
        let effort = Request::SetEffort {
            thread_id: d.thread.clone(),
            effort: Some(format!("{}", work.len())),
            agent: None,
        };
        d.ask(effort).await.unwrap();
        d.is_through().await;
        assert!(!d.has_ended());
    }
}

/// The message waits until the conversation is made shorter, and would then go
/// to an agent that nobody was asked about.
#[tokio::test]
async fn an_agent_nobody_was_asked_about_does_not_get_a_message_on_its_way() {
    for by_itself in [false, true] {
        let d = desk("ask", &[(CLAUDE, Some(1.0))], |c| {
            c.threads.compact_when_idle = true;
            c.threads.compact_idle_minutes = 0;
            c.threads.compact_min_tokens = 1;
        })
        .await;
        d.brings(CLAUDE);
        d.mode(PermissionMode::FullAccess).await;
        d.send("wait").await;
        d.heard(r#"claude ("full-access"): wait"#).await;
        let context = loft_protocol::ContextUse {
            tokens: 1000,
            window: None,
        };
        d.emit(CLAUDE, HarnessEvent::ContextUsed(context));
        d.go.notify_one();
        d.turns(1).await;
        d.send("two").await;
        d.heard(r#"claude ("full-access"): /compact"#).await;
        let pick = Request::SetPermissionMode {
            thread_id: d.thread.clone(),
            mode: Some(PermissionMode::AskAll),
            id: None,
            agent: None,
        };
        let mode = if by_itself {
            d.leaves_full_access().await;
            "ask-all"
        } else {
            assert_eq!(d.ask(pick).await.unwrap_err().code, ErrorCode::Conflict);
            "full-access"
        };
        d.go.notify_one();
        if by_itself {
            d.answer(DecisionKind::AllowOnce).await;
            assert!(d.has_ended());
        }
        d.turns(2).await;
        let sent = d.sent();
        assert_eq!(sent.last().unwrap(), &format!("claude ({mode:?}): two"));
        assert_eq!(sent.len(), 3);
    }
}

/// Whoever presses Stop wants quiet: neither another agent nor what is in line
/// goes on, after one press.
#[tokio::test]
async fn nobody_goes_on_after_an_agent_that_was_to_start_again_is_stopped() {
    let agents = [(CLAUDE, Some(40.0)), (CODEX, Some(28.0))];
    let d = desk("most_left", &agents, |c| c.threads.resume_at_reset = true).await;
    d.starts_again_after("background and a limit").await;
    d.looks(1).await;
    d.log();
    d.stop().await;
    d.heard("claude: ended").await;
    d.is_through().await;
    d.until(|_, _| !d.core.is_busy()).await;
    assert_eq!(d.thread().harness.as_str(), CLAUDE);
    d.turns(1).await;

    // Nearly out, and it is being looked up who gets what is in line.
    let agents = [(CLAUDE, Some(85.0)), (CODEX, Some(28.0))];
    let d = desk("most_left", &agents, |_| {}).await;
    let claude = HarnessId(CLAUDE.into());
    d.core.plan_use.heard(&claude, &report(85.0));
    d.core.plan_use.grow_old();
    let shut = d.door.clone().acquire_owned().await.unwrap();
    d.starts_again_after_a_turn(&["next"]).await;
    d.is_through().await;
    assert!(d.core.plan_use.is_changing(&d.thread));
    d.stop().await;
    d.heard("claude: ended").await;
    d.is_through().await;
    assert!(!d.thread().starts_again);
    drop(shut);
    d.looks(1).await;
    d.is_through().await;
    let now = d.thread();
    assert_eq!((now.harness.as_str(), now.starts_again), (CLAUDE, false));
    d.turns(1).await;
}

/// The engine's end is the agent's too.
#[tokio::test]
async fn an_agent_that_was_to_start_again_has_with_the_engine() {
    for (work_is_done, ends_by_itself) in [(false, true), (true, true), (true, false)] {
        let agents = [(CLAUDE, Some(1.0))];
        let mut d = desk_waiting(None, NEVER, "ask", &agents, |_| {}).await;
        d.starts_again_after("background").await;
        if work_is_done {
            d.works_on(&[]);
            d.until(|t, _| t.waiting_on.is_empty()).await;
            assert!(d.thread().starts_again);
        }
        if ends_by_itself {
            // It waits for the threads only so long.
            d.core.shutdown().await;
            d.until(|t, _| !t.starts_again).await;
        }
        d.restart();
        let now = d.thread();
        assert_eq!((now.starts_again, now.waiting_on.len()), (false, 0));
    }
}

/// The reset comes while its agent can't be sent anything. It goes on after,
/// unless the person stops it or another limit has stopped it since.
#[tokio::test]
async fn a_reset_is_not_lost_on_an_agent_that_has_to_start_again() {
    for then in [
        "goes on",
        "says a word",
        "says it as the reset comes",
        "says it as the engine ends",
        "is stopped",
        "has another limit",
    ] {
        let says = then.starts_with("says");
        let word_wait = if says { NEVER } else { Duration::ZERO };
        let agents = [(CLAUDE, Some(1.0))];
        let mut d = desk_waiting(None, word_wait, "ask", &agents, |c| {
            c.threads.resume_at_reset = true;
        })
        .await;
        d.starts_again_after("background and a limit").await;
        let is_late = then == "says it as the reset comes";
        if is_late {
            d.works_on(&[]);
            d.begins(2).await;
        }
        assert_eq!(d.core.resume_due(reset() + 60_000), None);
        d.is_through().await;
        assert!(d.thread().limit.unwrap().resume);
        match then {
            "is stopped" => {
                d.stop().await;
                d.heard("claude: ended").await;
                d.is_through().await;
                let now = d.thread();
                assert_eq!((now.limit, now.starts_again), (None, false));
                d.turns(1).await;
            }
            "has another limit" => {
                d.begins(2).await;
                let resets_at_ms = Some(reset());
                d.emit(
                    CLAUDE,
                    HarnessEvent::LimitReached(LimitHit { resets_at_ms }),
                );
                d.ends_as(2, TurnStatus::Failed).await;
                d.works_on(&[]);
                d.heard("claude: ended").await;
                d.is_through().await;
                assert!(d.thread().limit.unwrap().resume);
                d.turns(2).await;
            }
            "says it as the engine ends" => {
                // It may still say it in another turn, so it isn't ended.
                d.begins(2).await;
                d.works_on(&[]);
                d.ends(2).await;
                d.is_through().await;
                assert!(!d.has_ended() && d.thread().limit.unwrap().resume);
                d.core.shutdown().await;
                d.restart();
                assert_eq!(d.core.resume_due(reset() + 60_000), None);
                d.answer(DecisionKind::AllowOnce).await;
                d.turns(3).await;
                assert!(d.sent().pop().unwrap().ends_with(CARRY_ON));
                d.is_through().await;
                assert_eq!(d.thread().limit, None);
            }
            _ => {
                d.works_on(&[]);
                let mut n = 2;
                if says {
                    if !is_late {
                        d.begins(n).await;
                    }
                    // The next one may begin at once.
                    d.completes(TurnStatus::Completed);
                    n += 1;
                }
                d.answer(DecisionKind::AllowOnce).await;
                d.turns(n).await;
                assert!(d.sent().pop().unwrap().ends_with(CARRY_ON));
                assert!(!d.thread().starts_again);
            }
        }
    }
}

/// In full access again it needn't start again, and goes on at once. That reset
/// says nothing of the next limit.
#[tokio::test]
async fn a_reset_counts_once() {
    let d = desk("ask", &[(CLAUDE, Some(1.0))], |c| {
        c.threads.resume_at_reset = true;
    })
    .await;
    d.starts_again_after("background and a limit").await;
    assert_eq!(d.core.resume_due(reset() + 60_000), None);
    d.is_through().await;
    d.mode(PermissionMode::FullAccess).await;
    d.turns(2).await;
    d.send("another limit").await;
    d.turns(3).await;
    d.works_on(&[]);
    d.until(|t, _| t.waiting_on.is_empty()).await;
    d.is_through().await;
    assert!(d.thread().limit.unwrap().resume);
    d.turns(3).await;
}

/// The new agent was picked, and hasn't been sent anything yet.
#[tokio::test]
async fn an_agent_stopped_before_it_starts_gives_the_chat_back() {
    let agents = [(CLAUDE, Some(40.0)), (CODEX, Some(28.0))];
    let d = desk("ask", &agents, |c| c.threads.resume_at_reset = true).await;
    d.send("limit").await;
    d.until(|t, _| t.low.is_some()).await;
    // Both are in line before the thread looks at the first.
    let (goes_on, ()) = tokio::join!(d.hand_off(Some(CODEX)), d.stop());
    goes_on.unwrap();
    d.is_given_back(1).await;
}

/// As when it is given back: it may go on alone at the reset.
#[tokio::test]
async fn going_back_to_an_agent_that_waits_allows_it_no_more_than_it_had() {
    let agents = [(CLAUDE, Some(40.0)), (CODEX, Some(28.0))];
    let d = desk("ask", &agents, |c| c.threads.resume_at_reset = true).await;
    d.mode(PermissionMode::AskAll).await;
    d.send("limit").await;
    d.until(|t, _| t.low.is_some()).await;
    d.pick(CODEX).await;
    d.mode(PermissionMode::FullAccess).await;
    d.pick(CLAUDE).await;
    let now = d.thread();
    assert!(now.limit.unwrap().resume);
    assert_eq!(now.permission_mode, Some(PermissionMode::AskAll));
}

/// The pick was on its way as the agent changed.
#[tokio::test]
async fn a_model_picked_for_another_agent_is_not_taken() {
    let d = desk("ask", &[(CLAUDE, Some(1.0)), (CODEX, Some(1.0))], |_| {}).await;
    d.pick(CODEX).await;
    let before = d.thread();
    let model = |agent: &str| Request::SetModel {
        thread_id: d.thread.clone(),
        model: Some("one".into()),
        agent: Some(HarnessId(agent.into())),
    };
    let effort = |agent: &str| Request::SetEffort {
        thread_id: d.thread.clone(),
        effort: Some("high".into()),
        agent: Some(HarnessId(agent.into())),
    };
    for late in [model(CLAUDE), effort(CLAUDE)] {
        assert_eq!(d.ask(late).await.unwrap_err().code, ErrorCode::Conflict);
    }
    assert_eq!(d.thread(), before);
    d.ask(model(CODEX)).await.unwrap();
    d.ask(effort(CODEX)).await.unwrap();
    let now = d.thread();
    assert_eq!(
        (now.model.as_deref(), now.effort.as_deref()),
        (Some("one"), Some("high"))
    );
}

/// In a project the coordinator writes too, and resolves.
impl Desk {
    /// It writes `text`, whose agent is allowed what `by` is. Whether that
    /// waits.
    async fn told(&self, text: &str, by: &Thread) -> CoreResult<bool> {
        let message = Outgoing {
            from: Some(MessageFrom::Coordinator),
            most: Some(crate::agent_limits::writer(by)),
            ..Outgoing::typed(text.into(), vec![])
        };
        let room = Room::Queue(5);
        let said = self
            .core
            .thread_call(&self.thread, |reply| ThreadCmd::Deliver {
                message,
                room,
                step: None,
                reply,
            });
        said.await
            .map(|a| matches!(a, Response::Json { value } if value["waits"] == true))
    }

    async fn resolve(&self, stop: bool) -> CoreResult<Response> {
        let done = self
            .core
            .thread_call(&self.thread, |reply| ThreadCmd::Resolve {
                resolved: true,
                stop,
                by_agent: true,
                step: None,
                reply,
            });
        done.await
    }
}

/// What the coordinator writes to an agent that has to start again first
/// waits, and is what the new one gets.
#[tokio::test]
async fn an_agents_message_waits_for_one_that_starts_again() {
    let d = desk("ask", &[(CLAUDE, Some(1.0))], |_| {}).await;
    d.starts_again_after("background").await;
    let by = d.thread();
    assert!(d.told("two", &by).await.unwrap());
    d.is_through().await;
    d.turns(1).await;
    d.sent();
    d.works_on(&[]);
    d.answer(DecisionKind::AllowOnce).await;
    d.turns(2).await;
    let sent = d.sent();
    assert!(
        sent.len() == 1 && sent[0].starts_with(r#"claude ("ask-all")"#) && sent[0].contains("two"),
        "{sent:?}"
    );
}

/// Nor does it go to the old agent while it is being looked up who goes on.
/// An agent that gets the chat with more freedom than the writer has doesn't
/// get it at all.
#[tokio::test]
async fn an_agents_message_waits_for_the_agent_that_goes_on() {
    let agents = [(CLAUDE, Some(40.0)), (CODEX, Some(28.0))];
    let d = desk("most_left", &agents, |_| {}).await;
    d.mode(PermissionMode::ReadOnly).await;
    let by = d.thread();
    let shut = d.door.clone().acquire_owned().await.unwrap();
    d.send("limit").await;
    d.heard("codex: asked from outside").await;
    d.turns(1).await;
    assert!(d.told("two", &by).await.unwrap());
    d.is_through().await;
    d.turns(1).await;
    drop(shut);
    d.turns(3).await;
    let sent = d.sent();
    assert_eq!(sent.len(), 3, "{sent:?}");
    assert!(sent[1].starts_with(r#"codex ("read-only", told)"#) && sent[1].ends_with(CARRY_ON));
    assert!(sent[2].starts_with(r#"codex ("read-only")"#) && sent[2].contains("two"));

    d.mode(PermissionMode::Auto).await;
    let refused = d.told("three", &by).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::Forbidden);
}

/// Another agent, a new start and the reset are all over for a thread that is
/// resolved.
#[tokio::test]
async fn nothing_goes_on_in_a_resolved_thread() {
    let agents = [(CLAUDE, Some(40.0)), (CODEX, Some(28.0))];
    // Another one is being looked up.
    let d = desk("most_left", &agents, |c| c.threads.resume_at_reset = true).await;
    let shut = d.door.clone().acquire_owned().await.unwrap();
    d.send("limit").await;
    d.heard("codex: asked from outside").await;
    d.turns(1).await;
    assert_eq!(
        d.resolve(false).await.unwrap_err().code,
        ErrorCode::Conflict
    );
    d.resolve(true).await.unwrap();
    assert!(!d.thread().limit.unwrap().resume);
    drop(shut);
    d.looks(1).await;
    d.is_through().await;
    d.until(|_, _| !d.core.is_busy()).await;
    let now = d.thread();
    assert_eq!((now.harness.as_str(), now.is_resolved()), (CLAUDE, true));
    d.turns(1).await;

    // The reset comes after.
    assert_eq!(d.core.resume_due(reset() + 60_000), None);
    d.is_through().await;
    d.turns(1).await;
    assert!(d.thread().is_resolved());

    // It was to start again once its work is done.
    let d = desk("ask", &[(CLAUDE, Some(1.0))], |_| {}).await;
    d.starts_again_after("background").await;
    let by = d.thread();
    assert!(d.told("two", &by).await.unwrap());
    assert_eq!(
        d.resolve(false).await.unwrap_err().code,
        ErrorCode::Conflict
    );
    d.resolve(true).await.unwrap();
    d.heard("claude: ended").await;
    d.until(|t, _| !t.starts_again).await;
    d.is_through().await;
    let now = d.thread();
    assert!(now.is_resolved() && now.waiting_on.is_empty(), "{now:?}");
    d.turns(1).await;

    // It was just done when it was stopped, and more waits in line.
    let d = desk("ask", &[(CLAUDE, Some(1.0))], |_| {}).await;
    d.send("wait").await;
    d.until(|_, _| lock(&d.log).iter().any(|l| l.ends_with(": wait")))
        .await;
    let by = d.thread();
    assert!(d.told("two", &by).await.unwrap());
    d.resolve(true).await.unwrap();
    d.go.notify_one();
    d.turns(1).await;
    d.is_through().await;
    assert!(d.thread().is_resolved());
    d.turns(1).await;
}

/// What an agent writes meanwhile neither fails at the same limit nor makes
/// the thread forget that it goes on.
#[tokio::test]
async fn an_agents_message_waits_for_the_reset_too() {
    let d = desk("ask", &[(CLAUDE, Some(1.0))], |_| {}).await;
    d.waits_for_reset().await;
    // Nor is it sent when the engine starts what waits.
    d.core.begin_waiting(&d.thread).await.unwrap();
    // One that comes by itself, as an automation's, doesn't go at all.
    let scheduled = Outgoing::typed("three".into(), vec![]);
    let sent = d.core.send_in(&d.thread, scheduled, crate::Way::Scheduled);
    assert_eq!(sent.await.unwrap_err().code, ErrorCode::Conflict);
    d.turns(1).await;
    assert!(d.thread().limit.unwrap().resume);
    assert_eq!(d.core.resume_due(reset() + 60_000), None);
    d.turns(3).await;
    let sent = d.sent();
    assert!(
        sent.len() == 2 && sent[0].ends_with(CARRY_ON) && sent[1].ends_with("two"),
        "{sent:?}"
    );
}

/// It waits only as long as the thread does.
#[tokio::test]
async fn an_agents_message_goes_when_nobody_waits_for_the_reset_any_more() {
    let agents = [(CLAUDE, Some(1.0)), (CODEX, Some(1.0))];
    // The person lets it be.
    let d = desk("ask", &agents, |_| {}).await;
    d.waits_for_reset().await;
    d.ask(d.resumes(false)).await.unwrap();
    d.turns(2).await;
    assert!(d.sent().pop().unwrap().ends_with("two"));

    // Nor does it wait for good behind the person's own, once that is gone.
    let d = desk("ask", &agents, |_| {}).await;
    d.send("wait for the limit").await;
    d.enqueue("mine").await;
    d.go.notify_one();
    d.turns(1).await;
    d.ask(d.resumes(true)).await.unwrap();
    let by = d.thread();
    assert!(d.told("two", &by).await.unwrap());
    d.ask(d.resumes(false)).await.unwrap();
    d.is_through().await;
    d.turns(1).await;
    let line = d.core.with_store(|s| s.queue(&d.thread)).unwrap();
    let id = line[0].id;
    let thread_id = d.thread.clone();
    d.ask(Request::Dequeue { thread_id, id }).await.unwrap();
    d.turns(2).await;
    assert!(d.sent().pop().unwrap().ends_with("two"));

    // The going on waits for the person, who gave the thread more rights.
    let d = desk("ask", &agents, |_| {}).await;
    d.mode(PermissionMode::AskAll).await;
    let by = d.thread();
    d.told("limit", &by).await.unwrap();
    d.turns(1).await;
    d.ask(d.resumes(true)).await.unwrap();
    d.mode(PermissionMode::FullAccess).await;
    let full = d.thread();
    assert!(d.told("two", &full).await.unwrap());
    assert_eq!(d.core.resume_due(reset() + 60_000), None);
    d.turns(2).await;
    assert_eq!(d.queue(), [(CARRY_ON.to_owned(), true)]);
    assert!(d.sent().pop().unwrap().ends_with("two"));

    // Nobody goes on in an archived thread, but in one that is back.
    let d = desk("ask", &agents, |_| {}).await;
    d.waits_for_reset().await;
    let thread_id = d.thread.clone();
    d.ask(Request::ArchiveThread {
        thread_id: thread_id.clone(),
        force: true,
    })
    .await
    .unwrap();
    assert_eq!(d.core.resume_due(reset() + 60_000), None);
    d.ask(Request::UnarchiveThread { thread_id }).await.unwrap();
    d.turns(1).await;
    assert_eq!(d.core.resume_due(reset() + 60_000), None);
    d.turns(3).await;
    assert!(d.sent().pop().unwrap().ends_with("two"));
}

/// Who closes the window while they choose never says that they are done.
#[tokio::test]
async fn nobody_is_waited_for_for_ever_to_choose_an_agent() {
    let agents = [(CLAUDE, Some(1.0)), (CODEX, Some(1.0))];
    let d = desk_at(1000, None, Duration::ZERO, "ask", &agents, |_| {}).await;
    d.send("a mistake").await;
    d.turns(1).await;
    d.pick(CODEX).await;
    let by = d.thread();
    d.told("two", &by).await.unwrap();
    d.turns(2).await;
    assert!(d.sent().pop().unwrap().ends_with("two"));

    // Nor from the start of the engine on, if they picked it before, or in a
    // thread that they put away.
    for is_resolved in [false, true] {
        let speed = if is_resolved { 1 } else { 1000 };
        let mut d = desk_at(speed, None, Duration::ZERO, "ask", &agents, |_| {}).await;
        d.send("a mistake").await;
        d.turns(1).await;
        d.pick(CODEX).await;
        if is_resolved {
            d.resolve(false).await.unwrap();
        } else {
            let picked = d.thread().left.unwrap().picked_at_ms;
            while now_ms() < picked + 400 {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
        d.core.shutdown().await;
        d.restart();
        let by = d.thread();
        assert!(!d.told("two", &by).await.unwrap());
        d.turns(2).await;
    }

    // What runs for the chat is ended while they choose, and what came is in
    // line.
    let d = desk_at(1000, None, Duration::ZERO, "ask", &agents, |_| {}).await;
    d.send("a mistake").await;
    d.turns(1).await;
    d.pick(CODEX).await;
    let by = d.thread();
    d.told("two", &by).await.unwrap();
    d.core.stop_thread_actor(&d.thread).await.unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;
    d.is_through().await;
    d.turns(2).await;
}

/// Who is done choosing has said so for good, also when what runs for the
/// chat is started anew.
#[tokio::test]
async fn who_is_done_choosing_is_not_waited_for_again() {
    let agents = [(CLAUDE, Some(1.0)), (CODEX, Some(1.0))];
    let d = desk("ask", &agents, |_| {}).await;
    d.send("a mistake").await;
    d.turns(1).await;
    d.pick(CODEX).await;
    assert_ne!(d.thread().left.unwrap().picked_at_ms, 0);
    d.hand_off(Some(CODEX)).await.unwrap();
    let left = d.thread().left;
    assert!(left.is_none_or(|left| left.picked_at_ms == 0));
    d.turns(2).await;
}

/// The agent that was picked from the person's phone didn't get their message,
/// and the one before has the thread again. Nobody chooses any more then, and
/// what other agents wrote goes to that one.
#[tokio::test]
async fn going_back_ends_the_choosing_and_keeps_the_line() {
    let agents = [(CLAUDE, Some(1.0)), (CODEX, Some(1.0))];
    let d = desk("ask", &agents, |_| {}).await;
    d.send("a mistake").await;
    d.turns(1).await;
    let before = d.thread();
    d.pick(CODEX).await;
    assert!(d.told("two", &before).await.unwrap());
    d.is_through().await;
    d.turns(1).await;
    d.core.device_goes_back(before.clone(), None).await.unwrap();
    d.turns(2).await;
    let sent = d.sent().pop().unwrap();
    assert!(
        sent.starts_with("claude") && sent.ends_with("two"),
        "{sent}"
    );
    assert_eq!(d.queue(), []);

    // The person's own that came since was for the agent they picked.
    let d = desk("ask", &agents, |_| {}).await;
    d.send("a mistake").await;
    d.turns(1).await;
    let before = d.thread();
    d.pick(CODEX).await;
    assert!(d.told("two", &before).await.unwrap());
    d.enqueue("mine").await;
    let back = d.core.device_goes_back(before, None).await;
    assert_eq!(back.unwrap_err().code, ErrorCode::Conflict);
    assert_eq!(d.thread().harness.as_str(), CODEX);
}

/// Who stops a chat while they choose an agent for it has stopped it.
#[tokio::test]
async fn a_stop_ends_the_choosing_too() {
    let agents = [(CLAUDE, Some(1.0)), (CODEX, Some(1.0))];
    let mut d = desk("ask", &agents, |_| {}).await;
    let project = d.thread().project_id;
    d.thread = crate::project_tests::coordinator_of(&d.core, &project, CLAUDE)
        .await
        .id;
    d.send("a mistake").await;
    d.turns(1).await;
    d.pick(CODEX).await;
    let by = d.thread();
    assert!(d.told("two", &by).await.unwrap());
    d.stop().await;
    assert!(d.told("three", &by).await.unwrap());
    d.is_through().await;
    d.turns(1).await;
    let thread_id = d.thread.clone();
    let again = d.ask(Request::Interrupt { thread_id }).await;
    assert_eq!(again.unwrap_err().code, ErrorCode::Conflict);
    // It stays so when what runs for the chat is started anew.
    d.core.stop_thread_actor(&d.thread).await.unwrap();
    d.is_through().await;
    d.is_through().await;
    d.turns(1).await;
}

/// A picked agent that can't start leaves nothing waiting for it to go on.
#[tokio::test]
async fn a_picked_agent_that_cannot_start_holds_nothing() {
    let agents = [(CLAUDE, Some(1.0)), (CODEX, Some(1.0))];
    let d = desk("ask", &agents, |_| {}).await;
    d.send("a mistake").await;
    d.turns(1).await;
    d.fails(CODEX, Some(Fails::ToStart));
    d.pick(CODEX).await;
    let by = d.thread();
    assert!(d.told("two", &by).await.unwrap());
    d.picked(CODEX).await;
    d.until(|_, _| !d.core.is_busy()).await;
    d.fails(CODEX, None);
    d.core.begin_waiting(&d.thread).await.unwrap();
    d.turns(2).await;
    assert!(d.sent().pop().unwrap().ends_with("two"));
}

/// The limit has reset, but going on didn't work yet: it still comes first.
#[tokio::test]
async fn nothing_comes_before_a_going_on_that_is_tried_again() {
    let agents = [(CLAUDE, Some(1.0))];
    let d = desk_at(1000, None, Duration::ZERO, "ask", &agents, |c| {
        c.threads.resume_at_reset = true;
    })
    .await;
    d.waits_to_go_on().await;
    d.life().ends_after(usize::MAX);
    d.sent();
    let by = d.thread();
    assert!(d.told("two", &by).await.unwrap());
    let scheduled = Outgoing::typed("three".into(), vec![]);
    let sent = d.core.send_in(&d.thread, scheduled, crate::Way::Scheduled);
    assert_eq!(sent.await.unwrap_err().code, ErrorCode::Conflict);
    d.is_through().await;
    d.turns(1).await;
    d.has_room().await;
    d.turns(3).await;
    let sent = d.sent();
    assert!(
        matches!(&sent[..], [first, second]
            if first.ends_with(CARRY_ON) && second.ends_with("two")),
        "{sent:?}"
    );
}

/// The person picks another agent, and then its model: what was cut off goes on
/// first, whatever comes by itself meanwhile.
#[tokio::test]
async fn nothing_comes_before_what_a_picked_agent_goes_on_with() {
    for waits_before in [true, false] {
        let agents = [(CLAUDE, Some(1.0)), (CODEX, Some(1.0))];
        let d = desk("ask", &agents, |_| {}).await;
        if waits_before {
            d.waits_for_reset().await;
        } else {
            d.send("limit").await;
            d.turns(1).await;
            d.sent();
        }
        d.pick(CODEX).await;
        if !waits_before {
            let by = d.thread();
            assert!(d.told("two", &by).await.unwrap());
        }
        d.is_through().await;
        d.turns(1).await;
        d.picked(CODEX).await;
        d.turns(3).await;
        let sent = d.sent();
        assert!(
            matches!(&sent[..], [first, second]
                if first.ends_with(GOES_ON) && second.ends_with("two")),
            "{sent:?}"
        );
    }

    // The engine is ended while they choose.
    let agents = [(CLAUDE, Some(1.0)), (CODEX, Some(1.0))];
    let mut d = desk("ask", &agents, |_| {}).await;
    d.send("a mistake").await;
    d.turns(1).await;
    d.pick(CODEX).await;
    let by = d.thread();
    assert!(d.told("two", &by).await.unwrap());
    d.core.shutdown().await;
    d.restart();
    d.sent();
    d.core.begin_waiting(&d.thread).await.unwrap();
    // Nor does an automation's go.
    let scheduled = Outgoing::typed("three".into(), vec![]);
    let sent = d.core.send_in(&d.thread, scheduled, crate::Way::Scheduled);
    assert_eq!(sent.await.unwrap_err().code, ErrorCode::Conflict);
    d.turns(1).await;
    d.picked(CODEX).await;
    d.turns(3).await;
    let sent = d.sent();
    assert!(sent[0].ends_with(GOES_ON) && sent[1].ends_with("two"));

    // A command is for the old one alone: nothing goes on, and nothing waits.
    let agents = [(CLAUDE, Some(1.0)), (CODEX, Some(1.0))];
    let d = desk("ask", &agents, |_| {}).await;
    d.send("/compact limit").await;
    d.turns(1).await;
    d.ask(d.resumes(true)).await.unwrap();
    let by = d.thread();
    assert!(d.told("two", &by).await.unwrap());
    d.pick(CODEX).await;
    d.turns(2).await;
    assert!(d.sent().pop().unwrap().ends_with("two"));
}

/// To go on at the reset is kept or it isn't, never only said.
#[tokio::test]
async fn a_reset_that_could_not_be_written_down_can_be_asked_for_again() {
    let d = desk("ask", &[(CLAUDE, Some(1.0))], |_| {}).await;
    d.send("limit").await;
    d.turns(1).await;
    d.is_through().await;
    d.life().ends_after(0);
    let err = d.ask(d.resumes(true)).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::Internal);
    d.life().ends_after(usize::MAX);
    d.ask(d.resumes(true)).await.unwrap();
    assert!(d.thread().limit.unwrap().resume);
    assert_eq!(d.core.resume_due(reset() + 60_000), None);
    d.turns(2).await;
}

impl Desk {
    fn resumes(&self, on: bool) -> Request {
        let thread_id = self.thread.clone();
        Request::ResumeAtReset { thread_id, on }
    }

    /// Stopped by a limit, it goes on at the reset by the person's word, and
    /// "two" from another agent stands in line.
    async fn waits_for_reset(&self) {
        self.send("limit").await;
        self.turns(1).await;
        self.ask(self.resumes(true)).await.unwrap();
        self.sent();
        let by = self.thread();
        assert!(self.told("two", &by).await.unwrap());
    }

    fn life(&self) -> loft_store::Life {
        self.core.with_store(|s| Ok(s.life.clone())).unwrap()
    }

    /// Codex was to go on and couldn't, and the disk was full just then: how
    /// its turn ended isn't written down yet. `then` is the last thing the
    /// agent said.
    async fn ends_unwritten(&self, then: Option<HarnessEvent>) {
        self.fails(CODEX, Some(Fails::Opening));
        self.send("limit").await;
        self.heard(&format!(r#"codex ("ask-all", told): {GOES_ON}"#))
            .await;
        self.life().ends_after(0);
        let ended = HarnessEvent::TurnCompleted {
            status: TurnStatus::Failed,
            usage: None,
            error: Some("nobody is signed in".into()),
        };
        self.emit(CODEX, ended);
        if let Some(then) = then {
            self.emit(CODEX, then);
        }
        self.until(|_, _| self.life().refused() > 0).await;
        self.fails(CODEX, None);
        self.sent();
        self.life().ends_after(usize::MAX);
    }
}

/// With the end that wasn't written down the chat goes back to its agent, and
/// nothing goes to the other one, or comes from it, after that.
#[tokio::test]
async fn what_comes_before_an_end_is_written_goes_to_the_right_agent() {
    let agents = [(CLAUDE, Some(40.0)), (CODEX, Some(28.0))];
    for what in ["a message", "one in line", "a turn of its own"] {
        let d = desk("most_left", &agents, |_| {}).await;
        let is_its_own = what == "a turn of its own";
        d.ends_unwritten(is_its_own.then_some(HarnessEvent::TurnStarted))
            .await;
        match what {
            "a message" => d.send("two").await,
            "one in line" => d.enqueue("two").await,
            _ => {
                d.is_through().await;
                d.turns(2).await;
                d.send("two").await;
            }
        }
        d.turns(3).await;
        let now = d.thread();
        assert_eq!(now.harness.as_str(), CLAUDE, "{what}");
        let sent = d.sent();
        assert!(
            !sent.is_empty() && sent.iter().all(|s| s.starts_with("claude (")),
            "{what}: {sent:?}"
        );
    }
}

/// Whatever it had done, it has begun, for the thread and for its project.
#[tokio::test]
async fn an_agent_that_only_thought_has_begun() {
    let agents = [(CLAUDE, Some(40.0)), (CODEX, Some(28.0))];
    let mut d = desk("most_left", &agents, |c| c.threads.resume_at_reset = true).await;
    d.fails(CODEX, Some(Fails::Thinking));
    d.send("limit").await;
    d.until(|t, _| {
        let stage = t.left.as_ref().map(|left| left.stage);
        stage == Some(LeftStage::Began)
    })
    .await;
    d.emit(
        CODEX,
        HarnessEvent::ItemStarted {
            native_id: "a thought".into(),
            body: ItemBody::Reasoning { text: "Hm.".into() },
            parent: None,
        },
    );
    d.until(|_, _| {
        let (_, _, items, _) = thread_snapshot(&d.core, &d.thread);
        let is_it = |i: &Item| matches!(i.body, ItemBody::Reasoning { .. });
        items.iter().any(is_it)
    })
    .await;
    let turns = d.core.with_store(|s| s.turns(&d.thread)).unwrap();
    let items = d.core.with_store(|s| s.items(&d.thread)).unwrap();
    assert_eq!(took_over(&turns[1], &items), Some(true));
    assert_eq!(took_over(&turns[0], &items), None);
    d.sent();
    d.restart();
    d.until(|_, turns| turns.iter().all(|t| t.status.is_terminal()))
        .await;
    d.until(|_, _| !d.core.is_busy()).await;
    d.is_through().await;
    let now = d.thread();
    assert_eq!((now.harness.as_str(), now.limit), (CODEX, None));
    // Its coordinator decides.
    d.turns(2).await;
    assert_eq!(d.sent(), [""; 0]);
}

/// Going on at the reset can fail as much as anything.
#[tokio::test]
async fn a_reset_is_tried_again() {
    let agents = [(CLAUDE, Some(1.0))];
    for skip in 0..8 {
        let d = desk_at(1000, None, Duration::ZERO, "ask", &agents, |c| {
            c.threads.resume_at_reset = true;
        })
        .await;
        d.starts_again_after("background and a limit").await;
        assert_eq!(d.core.resume_due(reset() + 60_000), None);
        d.is_through().await;
        d.brings_if(CLAUDE, false);
        d.life().fails_once(skip);
        d.works_on(&[]);
        d.turns(2).await;
        d.until(|t, _| t.limit.is_none() && !t.starts_again).await;
        let sent = d.sent().pop().unwrap();
        assert!(sent.ends_with(CARRY_ON), "{skip}: {sent}");
    }

    // The person can still stop it.
    let d = desk_at(1000, None, Duration::ZERO, "ask", &agents, |c| {
        c.threads.resume_at_reset = true;
    })
    .await;
    d.starts_again_after("background and a limit").await;
    assert_eq!(d.core.resume_due(reset() + 60_000), None);
    d.is_through().await;
    d.brings_if(CLAUDE, false);
    d.life().ends_after(0);
    d.works_on(&[]);
    d.until(|_, _| d.life().refused() > 5).await;
    d.life().ends_after(usize::MAX);
    d.stop().await;
    d.until(|t, _| t.limit.is_none() && !t.starts_again).await;
    // The time of the next try comes, and nothing is left to try.
    d.core.plan_use.set_reset_time(true);
    d.is_through().await;
    d.is_through().await;
    d.turns(1).await;
}

/// A coordinator that is stopped while it is looked up who goes on for it
/// rests like one that is stopped at work.
#[tokio::test]
async fn a_coordinator_that_was_to_change_rests_when_it_is_stopped() {
    let agents = [(CLAUDE, Some(40.0)), (CODEX, Some(28.0))];
    let mut d = desk("most_left", &agents, |_| {}).await;
    let project = d.thread().project_id;
    d.thread = crate::project_tests::coordinator_of(&d.core, &project, CLAUDE)
        .await
        .id;
    let shut = d.door.clone().acquire_owned().await.unwrap();
    d.send("limit").await;
    d.heard("codex: asked from outside").await;
    d.turns(1).await;
    assert!(!d.core.is_stopped_coordinator(&d.thread));
    d.stop().await;
    assert!(d.core.is_stopped_coordinator(&d.thread));
    drop(shut);
    d.looks(1).await;
    d.is_through().await;
    d.turns(1).await;
}

/// Outside projects nobody else writes to a chat, and it goes on as if the
/// person had said so.
#[tokio::test]
async fn a_plain_chat_goes_on_in_plain_words() {
    let agents = [(CLAUDE, Some(40.0)), (CODEX, Some(28.0))];
    for when_low in ["ask", "most_left"] {
        let mut d = desk(when_low, &agents, |c| c.threads.resume_at_reset = true).await;
        let harness = HarnessId(CLAUDE.into());
        let made = d
            .ask(Request::CreateChat {
                harness,
                folder: None,
                own_copy: false,
            })
            .await
            .unwrap();
        let Response::Thread { thread } = made else {
            panic!("{made:?}")
        };
        assert!(thread.role.is_none());
        d.thread = thread.id;
        d.send("limit").await;
        if when_low == "ask" {
            d.until(|t, _| t.limit.is_some()).await;
            d.turns(1).await;
            assert_eq!(d.core.resume_due(reset() + 60_000), None);
        }
        d.turns(2).await;
        let last = d.sent().pop().unwrap();
        assert!(last.ends_with(&format!("): {CARRY_ON}")), "{last}");
    }
}

impl Desk {
    fn queue(&self) -> Vec<(String, bool)> {
        let queue = self.core.with_store(|s| s.queue(&self.thread)).unwrap();
        queue.into_iter().map(|m| (m.text, m.is_held)).collect()
    }

    /// Claude's turn, the `n`th, is ended by its limit.
    async fn ends_at_limit(&self, n: usize) {
        let resets_at_ms = Some(reset());
        self.emit(
            CLAUDE,
            HarnessEvent::LimitReached(LimitHit { resets_at_ms }),
        );
        self.works_on(&[]);
        self.ends_as(n, TurnStatus::Failed).await;
    }

    /// Going on at the reset doesn't work, again and again, until the disk
    /// has room again.
    async fn waits_to_go_on(&self) {
        self.starts_again_after("background and a limit").await;
        assert_eq!(self.core.resume_due(reset() + 60_000), None);
        self.is_through().await;
        self.brings_if(CLAUDE, false);
        let before = self.life().refused();
        self.life().ends_after(0);
        self.works_on(&[]);
        self.until(|_, _| self.life().refused() > before + 5).await;
        self.core.plan_use.set_reset_time(false);
    }

    /// The disk has room, and it is time for the next try, if there is one.
    async fn has_room(&self) {
        self.life().ends_after(usize::MAX);
        self.core.plan_use.set_reset_time(true);
        // Whatever the thread is asked, it looks at that.
        self.is_through().await;
    }
}

/// A turn that the agent began by itself goes on with what it was told, by
/// whom it was told.
#[tokio::test]
async fn an_agents_own_turn_gets_no_more_rights_at_the_reset() {
    let d = desk("ask", &[(CLAUDE, Some(1.0))], |c| {
        c.threads.resume_at_reset = true;
    })
    .await;
    d.mode(PermissionMode::AskAll).await;
    let by = d.thread();
    assert!(!d.told("background", &by).await.unwrap());
    d.turns(1).await;
    d.begins(2).await;
    d.ends_at_limit(2).await;
    d.until(|t, _| t.limit.is_some()).await;
    d.mode(PermissionMode::FullAccess).await;
    d.sent();
    assert_eq!(d.core.resume_due(reset() + 60_000), None);
    d.until(|t, _| t.limit.is_none()).await;
    d.is_through().await;
    assert_eq!(d.queue(), [(CARRY_ON.to_owned(), true)]);
    assert_eq!(d.sent(), [""; 0]);

    // After the person's own word it is theirs.
    d.send("three").await;
    d.turns(3).await;
    d.begins(4).await;
    d.ends_at_limit(4).await;
    d.until(|t, _| t.limit.is_some()).await;
    assert_eq!(d.core.resume_due(reset() + 60_000), None);
    d.turns(5).await;
    assert!(d.sent().pop().unwrap().ends_with(CARRY_ON));
}

/// The person stopped it, and its agent began one more turn by itself: at the
/// reset nothing goes on that they haven't asked for since.
#[tokio::test]
async fn nothing_goes_on_at_the_reset_after_a_stop() {
    let d = desk("ask", &[(CLAUDE, Some(1.0))], |c| {
        c.threads.resume_at_reset = true;
    })
    .await;
    d.send("background").await;
    d.turns(1).await;
    d.begins(2).await;
    d.is_through().await;
    d.stop().await;
    d.turns(2).await;
    d.begins(3).await;
    d.ends_at_limit(3).await;
    d.until(|t, _| t.limit.is_some()).await;
    assert!(!d.thread().limit.unwrap().resume);
    assert!(d.core.is_stopped(&d.thread));
    d.core.resume_due(reset() + 60_000);
    d.is_through().await;
    d.turns(3).await;
}

/// Nor at the reset that was to come when it was stopped.
#[tokio::test]
async fn a_stop_before_it_starts_again_stops_the_reset_too() {
    let d = desk("ask", &[(CLAUDE, Some(1.0))], |c| {
        c.threads.resume_at_reset = true;
    })
    .await;
    d.starts_again_after("background and a limit").await;
    assert!(d.thread().limit.unwrap().resume);
    d.stop().await;
    d.heard("claude: ended").await;
    assert!(!d.thread().limit.unwrap().resume);
    assert_eq!(d.core.resume_due(reset() + 60_000), None);
    d.is_through().await;
    d.until(|_, _| !d.core.is_busy()).await;
    d.turns(1).await;
}

/// Stopped while its agent was about to start again: that is a stop too.
#[tokio::test]
async fn a_stop_before_it_starts_again_is_written_down() {
    let d = desk_waiting(None, NEVER, "ask", &[(CLAUDE, Some(1.0))], |_| {}).await;
    d.starts_again_after("background").await;
    assert!(!d.core.is_stopped(&d.thread));
    d.stop().await;
    assert!(d.core.is_stopped(&d.thread));
    d.heard("claude: ended").await;
    d.send("two").await;
    d.answer(DecisionKind::AllowOnce).await;
    d.turns(2).await;
    assert_eq!(d.thread().stopped_at_ms, None);
    assert!(!d.core.is_stopped(&d.thread));
}

/// Nor when it was just being looked up who else could go on.
#[tokio::test]
async fn a_stop_while_another_agent_is_looked_for_stops_the_reset_too() {
    let agents = [(CLAUDE, Some(40.0)), (CODEX, Some(28.0))];
    let d = desk("most_left", &agents, |c| c.threads.resume_at_reset = true).await;
    let shut = d.door.clone().acquire_owned().await.unwrap();
    d.send("limit").await;
    d.until(|_, _| d.core.plan_use.is_changing(&d.thread)).await;
    assert!(d.thread().limit.unwrap().resume);
    d.stop().await;
    drop(shut);
    d.until(|_, _| !d.core.is_busy()).await;
    let now = d.thread();
    assert_eq!(
        (now.harness.as_str(), now.limit.unwrap().resume),
        (CLAUDE, false)
    );
    assert_eq!(d.core.resume_due(reset() + 60_000), None);
    d.is_through().await;
    d.turns(1).await;
}

/// What the next agent isn't to be sent without the person holds up nothing
/// else.
#[tokio::test]
async fn a_held_go_on_holds_nothing_else() {
    a_held_go_on_holds_nothing_else_if(false).await;
    a_held_go_on_holds_nothing_else_if(true).await;
}

async fn a_held_go_on_holds_nothing_else_if(resumes: bool) {
    let agents = [(CLAUDE, Some(40.0)), (CODEX, Some(28.0))];
    let d = desk("most_left", &agents, |c| {
        c.threads.resume_at_reset = resumes;
    })
    .await;
    d.mode(PermissionMode::AskAll).await;
    let by = d.thread();
    let shut = d.door.clone().acquire_owned().await.unwrap();
    d.told("limit", &by).await.unwrap();
    d.heard("codex: asked from outside").await;
    d.turns(1).await;
    d.mode(PermissionMode::FullAccess).await;
    let full = d.thread();
    assert!(d.told("two", &full).await.unwrap());
    drop(shut);
    d.turns(2).await;
    d.until(|_, _| !d.core.is_busy()).await;
    assert_eq!(d.queue(), [(CARRY_ON.to_owned(), true)]);
    let last = d.sent().pop().unwrap();
    assert!(
        last.starts_with("codex (") && last.contains("two"),
        "{last}"
    );
    d.ask(Request::SetThreadResolved {
        thread_id: d.thread.clone(),
        resolved: true,
    })
    .await
    .unwrap();
}

/// The next agent's first message is held behind its card: that agent has the
/// chat then, and nobody else goes on.
#[tokio::test]
async fn a_go_on_held_behind_a_card_is_there_once() {
    let agents = [(CLAUDE, Some(40.0)), (CODEX, Some(28.0))];
    let d = desk("most_left", &agents, |c| c.threads.resume_at_reset = true).await;
    d.mode(PermissionMode::AskAll).await;
    let by = d.thread();
    d.brings(CODEX);
    d.told("limit", &by).await.unwrap();
    d.until(|t, _| t.status == ThreadStatus::WaitingApproval)
        .await;
    d.mode(PermissionMode::FullAccess).await;
    d.answer(DecisionKind::AllowOnce).await;
    d.turns(2).await;
    d.until(|_, _| !d.core.is_busy()).await;
    let now = d.thread();
    assert_eq!(
        (now.harness.as_str(), now.limit, now.left),
        (CODEX, None, None)
    );
    assert_eq!(d.queue(), [(CARRY_ON.to_owned(), true)]);
    assert_eq!(d.core.resume_due(reset() + 60_000), None);
    d.is_through().await;
    d.turns(2).await;

    let queue = d.core.with_store(|s| s.queue(&d.thread)).unwrap();
    d.sent();
    d.ask(Request::SendQueued {
        thread_id: d.thread.clone(),
        id: queue[0].id,
    })
    .await
    .unwrap();
    d.turns(3).await;
    let sent = d.sent();
    assert!(
        sent.len() == 1 && sent[0].starts_with("codex (") && sent[0].ends_with(CARRY_ON),
        "{sent:?}"
    );
}

/// Also if it is put away between two agents.
#[tokio::test]
async fn a_resolved_thread_given_back_does_not_go_on() {
    let agents = [(CLAUDE, Some(40.0)), (CODEX, Some(28.0))];
    let d = desk("ask", &agents, |c| c.threads.resume_at_reset = true).await;
    d.send("limit").await;
    d.until(|t, _| t.low.is_some()).await;
    // Both are in line before the thread looks at the first.
    let (goes_on, put_away) = tokio::join!(d.hand_off(Some(CODEX)), d.resolve(true));
    goes_on.unwrap();
    put_away.unwrap();
    d.is_through().await;
    let now = d.thread();
    assert_eq!((now.harness.as_str(), now.is_resolved()), (CLAUDE, true));
    assert!(now.limit.is_none_or(|limit| !limit.resume));
    assert_eq!(d.core.resume_due(reset() + 60_000), None);
    d.is_through().await;
    d.turns(1).await;
    assert!(d.thread().is_resolved());
}

/// Whoever the person picks meanwhile isn't told to go on.
#[tokio::test]
async fn a_reset_is_not_the_next_agents() {
    let agents = [(CLAUDE, Some(1.0)), (CODEX, Some(1.0))];
    let d = desk_at(1000, None, Duration::ZERO, "ask", &agents, |c| {
        c.threads.resume_at_reset = true;
    })
    .await;
    d.waits_to_go_on().await;
    d.life().ends_after(usize::MAX);
    d.pick(CODEX).await;
    d.sent();
    d.has_room().await;
    d.is_through().await;
    assert_eq!(d.sent(), [""; 0]);
    d.turns(1).await;
}

/// Nor does a pick that couldn't be written down change anything.
#[tokio::test]
async fn a_pick_that_fails_leaves_the_reset() {
    for by_hand in [true, false] {
        let agents = [(CLAUDE, Some(1.0)), (CODEX, Some(1.0))];
        let d = desk_at(1000, None, Duration::ZERO, "ask", &agents, |c| {
            c.threads.resume_at_reset = true;
        })
        .await;
        d.waits_to_go_on().await;
        let asked = if by_hand {
            d.try_pick(CODEX).await
        } else {
            d.hand_off(Some(CODEX)).await
        };
        assert_eq!(asked.unwrap_err().code, ErrorCode::Internal);
        d.sent();
        d.has_room().await;
        d.turns(2).await;
        let (now, sent) = (d.thread(), d.sent());
        assert_eq!((now.harness.as_str(), now.limit), (CLAUDE, None));
        assert!(
            sent.len() == 1 && sent[0].starts_with("claude (") && sent[0].ends_with(CARRY_ON),
            "{sent:?}"
        );
    }
}

/// A Stop that couldn't be written down is none, and the person is told.
#[tokio::test]
async fn a_stop_holds_or_fails() {
    let agents = [(CLAUDE, Some(1.0))];
    let d = desk_at(1000, None, Duration::ZERO, "ask", &agents, |c| {
        c.threads.resume_at_reset = true;
    })
    .await;
    d.waits_to_go_on().await;
    let thread_id = d.thread.clone();
    assert!(d.ask(Request::Interrupt { thread_id }).await.is_err());
    assert!(d.thread().limit.unwrap().resume);
    d.life().ends_after(usize::MAX);
    d.stop().await;
    assert_eq!(d.thread().limit, None);
    d.turns(1).await;
}

/// It holds for what agents wrote, too: until the next that one writes, and a
/// coordinator goes on only when the person writes.
#[tokio::test]
async fn a_stop_holds_for_what_waits_in_line() {
    for is_coordinator in [false, true] {
        let agents = [(CLAUDE, Some(1.0))];
        let mut d = desk_at(1000, None, Duration::ZERO, "ask", &agents, |c| {
            c.threads.resume_at_reset = true;
        })
        .await;
        if is_coordinator {
            let project = d.thread().project_id;
            d.thread = crate::project_tests::coordinator_of(&d.core, &project, CLAUDE)
                .await
                .id;
        }
        d.waits_to_go_on().await;
        d.life().ends_after(usize::MAX);
        d.sent();
        let by = d.thread();
        assert!(d.told("two", &by).await.unwrap());
        d.stop().await;
        d.core.plan_use.set_reset_time(true);
        d.is_through().await;
        d.is_through().await;
        d.turns(1).await;
        assert_eq!(d.queue(), [("two".to_owned(), false)]);
        assert!(d.told("three", &by).await.unwrap());
        if is_coordinator {
            d.is_through().await;
            d.turns(1).await;
        } else {
            d.turns(3).await;
        }
    }
}

/// What comes after a message that waits for the person needn't wait.
#[tokio::test]
async fn the_line_goes_on_past_a_message_held_behind_a_card() {
    let agents = [(CLAUDE, Some(1.0)), (CODEX, Some(1.0))];
    let d = desk("ask", &agents, |_| {}).await;
    d.mode(PermissionMode::AskAll).await;
    let by = d.thread();
    d.brings(CLAUDE);
    d.told("two", &by).await.unwrap();
    d.until(|t, _| t.status == ThreadStatus::WaitingApproval)
        .await;
    d.mode(PermissionMode::FullAccess).await;
    let full = d.thread();
    assert!(d.told("three", &full).await.unwrap());
    d.answer(DecisionKind::AllowOnce).await;
    d.turns(2).await;
    assert_eq!(d.queue(), [("two".to_owned(), true)]);
    let sent = d.sent();
    assert!(sent.len() == 1 && sent[0].ends_with("three"), "{sent:?}");
    // Nor does another agent hear it by the way.
    d.pick(CODEX).await;
    d.send("four").await;
    d.turns(3).await;
    let handoffs = d.handoffs();
    let [ItemBody::Handoff { text, .. }] = &handoffs[..] else {
        panic!("{handoffs:?}");
    };
    assert!(text.contains("three") && !text.contains("two"), "{text}");
}

/// An agent picked after that has nothing to go on with, and is told once if
/// it has.
#[tokio::test]
async fn an_agent_picked_after_a_held_message_adds_none() {
    let agents = [(CLAUDE, Some(1.0)), (CODEX, Some(1.0))];
    let d = desk("ask", &agents, |_| {}).await;
    d.mode(PermissionMode::AskAll).await;
    let by = d.thread();
    d.brings(CLAUDE);
    d.told("two", &by).await.unwrap();
    d.until(|t, _| t.status == ThreadStatus::WaitingApproval)
        .await;
    d.mode(PermissionMode::FullAccess).await;
    d.answer(DecisionKind::AllowOnce).await;
    d.turns(1).await;
    d.pick(CODEX).await;
    d.picked(CODEX).await;
    d.is_through().await;
    assert_eq!(d.queue(), [("two".to_owned(), true)]);

    let d = desk("ask", &agents, |c| c.threads.resume_at_reset = true).await;
    d.mode(PermissionMode::AskAll).await;
    let by = d.thread();
    d.told("limit", &by).await.unwrap();
    d.until(|t, _| t.limit.is_some()).await;
    d.mode(PermissionMode::FullAccess).await;
    assert_eq!(d.core.resume_due(reset() + 60_000), None);
    d.until(|t, _| t.limit.is_none()).await;
    assert_eq!(d.queue(), [(CARRY_ON.to_owned(), true)]);
    d.pick(CODEX).await;
    d.picked(CODEX).await;
    d.is_through().await;
    assert_eq!(d.queue(), [(CARRY_ON.to_owned(), true)]);
    // Where that one may do no more, it goes on with it.
    d.sent();
    d.mode(PermissionMode::AskAll).await;
    d.picked(CODEX).await;
    d.turns(2).await;
    d.until(|_, _| !d.core.is_busy()).await;
    assert_eq!((d.queue().len(), d.sent().len()), (0, 1));
}

/// Nobody stopped a coordinator whose message waits for the person.
#[tokio::test]
async fn a_held_message_stops_no_coordinator() {
    let mut d = desk("ask", &[(CLAUDE, Some(1.0))], |_| {}).await;
    let project = d.thread().project_id;
    d.thread = crate::project_tests::coordinator_of(&d.core, &project, CLAUDE)
        .await
        .id;
    d.mode(PermissionMode::AskAll).await;
    let by = d.thread();
    d.brings(CLAUDE);
    d.told("two", &by).await.unwrap();
    d.until(|t, _| t.status == ThreadStatus::WaitingApproval)
        .await;
    d.mode(PermissionMode::FullAccess).await;
    d.answer(DecisionKind::AllowOnce).await;
    d.turns(1).await;
    assert_eq!(d.queue().len(), 1);
    assert!(!d.core.is_stopped_coordinator(&d.thread));
    let full = d.thread();
    assert!(!d.told("three", &full).await.unwrap());
    d.turns(2).await;
}

/// Nobody else would know that it has to be sent.
#[tokio::test]
async fn the_person_is_told_of_a_held_message() {
    let mut d = desk("ask", &[(CLAUDE, Some(1.0))], |_| {}).await;
    drop(d.core.spawn_projects());
    let (thread, project) = (d.thread.clone(), d.thread().project_id);
    let coordinator = crate::project_tests::coordinator_of(&d.core, &project, CLAUDE).await;
    d.thread = coordinator.id.clone();
    d.send("Begin.").await;
    d.turns(1).await;
    d.thread = thread;
    d.mode(PermissionMode::AskAll).await;
    let by = d.thread();
    d.brings(CLAUDE);
    d.told("two", &by).await.unwrap();
    d.until(|t, _| t.status == ThreadStatus::WaitingApproval)
        .await;
    d.mode(PermissionMode::FullAccess).await;
    d.answer(DecisionKind::AllowOnce).await;
    d.turns(1).await;
    crate::project_tests::until("there is a card", || {
        let items = d.core.with_store(|s| s.items(&coordinator.id)).unwrap();
        items.iter().any(|item| {
            matches!(&item.body, ItemBody::Card { words, .. } if words.contains("Waits for you"))
        })
    })
    .await;
}

/// The new coordinator may do less than its threads, and only the person can
/// change that.
#[tokio::test]
async fn the_person_is_told_which_threads_a_new_coordinator_cant_write_to() {
    let agents = [(CLAUDE, Some(40.0)), (CODEX, Some(28.0))];
    let mut d = desk("ask", &agents, |_| {}).await;
    let (own, project) = (d.thread(), d.thread().project_id);
    assert_eq!((own.permission_mode, own.number()), (None, Some(1)));
    let create = Request::CreateThread {
        project_id: project.clone(),
        harness: HarnessId(CLAUDE.into()),
        title: None,
    };
    let Response::Thread { thread: other } = d.ask(create).await.unwrap() else {
        panic!("no thread");
    };
    d.thread = other.id;
    d.mode(PermissionMode::ReadOnly).await;
    d.thread = crate::project_tests::coordinator_of(&d.core, &project, CLAUDE)
        .await
        .id;
    d.send("Begin.").await;
    d.turns(1).await;
    let warned = |d: &Desk| {
        let items = thread_snapshot(&d.core, &d.thread).2;
        let notices = items.into_iter().filter_map(|item| match item.body {
            ItemBody::Notice { text, .. } if text.contains("can't write to") => Some(text),
            _ => None,
        });
        notices.collect::<Vec<_>>()
    };
    assert_eq!(warned(&d), Vec::<String>::new());
    d.pick(CODEX).await;
    let told = warned(&d);
    assert!(
        told.len() == 1 && told[0].starts_with("Codex can't write to t1:"),
        "{told:?}"
    );
    d.pick(CLAUDE).await;
    assert_eq!(warned(&d).len(), 1);
}

#[tokio::test]
async fn nobody_takes_over_in_an_archived_project() {
    let agents = [(CLAUDE, Some(40.0)), (CODEX, Some(28.0))];
    let d = desk("most_left", &agents, |_| {}).await;
    d.send("wait for the limit").await;
    let project_id = d.thread().project_id;
    let archive = Request::ArchiveProject {
        project_id,
        archived: true,
    };
    d.ask(archive).await.unwrap();
    d.go.notify_one();
    d.turns(1).await;
    d.looks(1).await;
    let now = d.thread();
    assert_eq!((now.harness.as_str(), now.low), (CLAUDE, None));
    assert_eq!(d.handoffs().len(), 0);
}
