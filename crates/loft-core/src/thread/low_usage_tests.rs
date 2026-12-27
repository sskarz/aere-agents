// Changed for Aere Agents.
//! Agents that run low, with stand-ins for Claude Code, Codex and the others:
//! what they say of their plans is written here, and what they are sent is
//! kept, in order.

use super::low_usage::MAX_IN_A_ROW;
use super::*;
use crate::tests::{new_thread, thread_snapshot, wait_for};
use crate::{CoreOptions, lock};
use loft_harness::{Capabilities, Harness, LimitHit, Offered};
use loft_protocol::{LowUsage, ModeInfo, OtherAgent, Request, ThreadId, Told};
use loft_store::Store;
use serde_json::{Value, json};
use std::sync::Mutex;
use std::time::Duration;
use tokio::sync::{Notify, Semaphore};

type Log = Arc<Mutex<Vec<String>>>;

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
}

/// What goes wrong with an agent, whatever it is told.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Fails {
    ToStart,
    /// It takes the message, and that's all.
    AtOnce,
    AfterAWord,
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
        Capabilities::default()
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

    fn open_session(&self, cfg: SessionConfig) -> anyhow::Result<SessionHandle> {
        let fails = *lock(&self.fails);
        anyhow::ensure!(fails != Some(Fails::ToStart), "nobody is signed in");
        let (handle, mut ends) = SessionHandle::pair();
        let (id, log, go) = (self.id, self.log.clone(), self.go.clone());
        let (used, door) = (self.used.clone(), self.door.clone());
        *lock(&self.events) = Some(ends.events.clone());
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
                        ends.emit(HarnessEvent::TurnStarted);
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
                        if input.text.contains("wait") {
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
    _dir: tempfile::TempDir,
}

/// A thread of the first of `agents` (each with the percent it has used).
/// All are installed and signed in.
async fn desk(
    when_low: &str,
    agents: &[(&'static str, Option<f64>)],
    change: impl FnOnce(&mut loft_config::Config),
) -> Desk {
    desk_resting(None, when_low, agents, change).await
}

/// An agent that has had nothing to do for `rest` is ended.
async fn desk_resting(
    rest: Option<Duration>,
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
        agent.default_permission_mode = "harness-default".into();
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
        };
        used.insert(*id, stand_in.used.clone());
        events.insert(*id, stand_in.events.clone());
        fails.insert(*id, stand_in.fails.clone());
        harnesses.push(Arc::new(stand_in));
    }
    let home = dir.path().to_string_lossy();
    let env = [
        ("ANTHROPIC_API_KEY", "none"),
        ("OPENAI_API_KEY", "none"),
        ("PATH", ""),
        ("HOME", &home),
        ("USERPROFILE", &home),
    ];
    let core = Core::new(
        Store::open_in_memory().unwrap(),
        harnesses,
        CoreOptions {
            flush_interval: Duration::from_millis(20),
            // The stand-ins don't say when they have ended.
            stop_wait: Duration::from_millis(20),
            idle_timeout: rest,
            config,
            env: Arc::new(env.map(|(k, v)| (k.into(), v.into())).into()),
            attachments_dir: dir.path().join("attachments"),
            secrets_dir: dir.path().join("secrets"),
            ..Default::default()
        },
    );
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
        self.ask(Request::SetThreadHarness {
            thread_id: self.thread.clone(),
            harness: HarnessId(agent.into()),
            model: None,
            effort: None,
        })
        .await
        .unwrap();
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
        wait_for(&self.core, &self.thread, there).await;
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
                format!(r#"codex ("ask-all", told): {CARRY_ON}"#),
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
        c.harness.codex.default_permission_mode = "full-access".into();
        c.harness.claude.default_permission_mode = "read-only".into();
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
            agent.default_permission_mode = "auto".into();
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
            stop_wait: Duration::from_millis(20),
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
        let thread_id = d.thread.clone();
        d.ask(Request::Interrupt { thread_id }).await.unwrap();
        d.until(|_, _| !d.core.is_busy()).await;
        drop(shut);
        d.looks(1).await;
        assert_eq!(status(), "idle");
        assert_eq!(d.sent(), [format!("claude (null): {text}")]);
        assert_eq!(d.thread().harness.as_str(), CLAUDE);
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

/// By hand it is the same as by itself: no more freedom, and what the old one
/// was cut off in goes on at once, whatever cut it off.
#[tokio::test]
async fn an_agent_picked_by_hand_goes_on_where_the_old_one_was_cut_off() {
    for (text, at_limit) in [("limit", true), ("a mistake", false), ("stopped", false)] {
        let agents = [(CLAUDE, Some(40.0)), (CODEX, Some(28.0))];
        let d = desk("ask", &agents, |c| {
            c.harness.codex.default_permission_mode = "full-access".into();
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
        assert_eq!(
            d.sent(),
            [format!(r#"codex ("ask-all", told): {CARRY_ON}"#)]
        );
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
    assert_eq!(d.sent(), [format!("claude (null): {CARRY_ON}")]);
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
        c.harness.codex.default_permission_mode = "full-access".into();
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
        let carry_on = format!("claude (null): {CARRY_ON}");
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
        let carry_on = format!(r#"codex ("ask-all", told): {CARRY_ON}"#);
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
            assert_eq!(
                d.sent(),
                [format!(r#"codex ("ask-all", told): {CARRY_ON}"#)]
            );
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
    let sent = d.core.send_message(&d.thread, "wait".into(), vec![], false);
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
    let carry_on = format!(r#"codex ("ask-all", told, with a file): {CARRY_ON}"#);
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
    d.ask(Request::SetModel { thread_id, model }).await.unwrap();
    assert_eq!(d.thread().low, None);
}

#[tokio::test]
async fn an_automations_message_is_no_word_from_the_person() {
    for by_person in [true, false] {
        let agents = [(CLAUDE, Some(96.0)), (CODEX, Some(28.0))];
        let d = desk("ask", &agents, |_| {}).await;
        d.send("one").await;
        d.until(|t, _| t.low.is_some()).await;
        let text = "wait".to_owned();
        let sent = d.core.send_message(&d.thread, text, vec![], by_person);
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
