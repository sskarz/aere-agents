//! Agents that run low, with stand-ins for Claude Code, Codex and the others:
//! what they say of their plans is written here, and what they are sent is
//! kept, in order.

use super::low_usage::MAX_IN_A_ROW;
use super::*;
use crate::tests::{new_thread, thread_snapshot, wait_for};
use crate::{CoreOptions, lock};
use loft_harness::{Capabilities, Harness, LimitHit};
use loft_protocol::{LowUsage, OtherAgent, Request, ThreadId, Told};
use loft_store::Store;
use serde_json::{Value, json};
use std::sync::Mutex;
use std::time::Duration;
use tokio::sync::Notify;

type Log = Arc<Mutex<Vec<String>>>;

/// An agent that answers every message at once. "limit" in it: its limit
/// ends the turn. "background": it leaves something running. "wait": it ends
/// the turn when `go` says so.
struct StandIn {
    id: &'static str,
    /// Percent used; `None`: it doesn't say.
    used: Arc<Mutex<Option<f64>>>,
    log: Log,
    go: Arc<Notify>,
    /// The running session's, to end what is in the background.
    events: Arc<Mutex<Option<mpsc::UnboundedSender<HarnessEvent>>>>,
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

    fn plan_limits(
        &self,
        _env: &HashMap<String, String>,
        _binary: Option<std::path::PathBuf>,
    ) -> anyhow::Result<Option<Value>> {
        lock(&self.log).push(format!("{}: asked from outside", self.id));
        Ok(self.report())
    }

    fn open_session(&self, cfg: SessionConfig) -> anyhow::Result<SessionHandle> {
        let (handle, mut ends) = SessionHandle::pair();
        let (id, log, go) = (self.id, self.log.clone(), self.go.clone());
        let used = self.used.clone();
        *lock(&self.events) = Some(ends.events.clone());
        let mode = serde_json::to_value(cfg.permission_mode)?;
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
                        lock(&log).push(format!("{id} ({mode}{told}): {}", input.text));
                        ends.emit(HarnessEvent::TurnStarted);
                        if input.text.contains("wait") {
                            go.notified().await;
                        }
                        if input.text.contains("background") {
                            ends.emit(HarnessEvent::BackgroundTasks(vec!["a build".into()]));
                        }
                        let limit = input.text.contains("limit");
                        if limit {
                            ends.emit(HarnessEvent::LimitReached(LimitHit {
                                resets_at_ms: Some(reset()),
                            }));
                        }
                        ends.emit(HarnessEvent::TurnCompleted {
                            status: if limit {
                                TurnStatus::Failed
                            } else {
                                TurnStatus::Completed
                            },
                            usage: None,
                            error: None,
                        });
                    }
                    SessionCommand::Limits { reply } => {
                        lock(&log).push(format!("{id}: asked"));
                        if let Some(used) = *lock(&used) {
                            let _ = reply.send(Ok(report(used)));
                        }
                    }
                    SessionCommand::Shutdown => break,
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
    used: HashMap<&'static str, Arc<Mutex<Option<f64>>>>,
    events: HashMap<&'static str, Arc<Mutex<Option<mpsc::UnboundedSender<HarnessEvent>>>>>,
    _dir: tempfile::TempDir,
}

/// A thread of the first of `agents` (each with the percent it has used).
/// All are installed and signed in.
async fn desk(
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
    }
    config.threads.when_low = when_low.into();
    change(&mut config);
    let (log, go) = (Log::default(), Arc::new(Notify::new()));
    let (mut used, mut events) = (HashMap::new(), HashMap::new());
    let mut harnesses: Vec<Arc<dyn Harness>> = vec![Arc::new(loft_harness::fake::FakeHarness)];
    for (id, percent) in agents {
        let stand_in = StandIn {
            id,
            used: Arc::new(Mutex::new(*percent)),
            log: log.clone(),
            go: go.clone(),
            events: Arc::default(),
        };
        used.insert(*id, stand_in.used.clone());
        events.insert(*id, stand_in.events.clone());
        harnesses.push(Arc::new(stand_in));
    }
    let env = [
        ("ANTHROPIC_API_KEY", "none"),
        ("OPENAI_API_KEY", "none"),
        ("PATH", ""),
    ];
    let core = Core::new(
        Store::open_in_memory().unwrap(),
        harnesses,
        CoreOptions {
            flush_interval: Duration::from_millis(20),
            config,
            env: Arc::new(env.map(|(k, v)| (k.into(), v.into())).into()),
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
        used,
        events,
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
        let (thread_id, text) = (self.thread.clone(), text.into());
        let attachments = vec![];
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
        })
        .await
        .unwrap();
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

    fn emit(&self, agent: &str, event: HarnessEvent) {
        let sender = lock(&self.events[agent]).clone();
        sender.unwrap().send(event).unwrap();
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
    assert_eq!(d.log()[0], r#"codex ("ask-all", told): on dark paper"#);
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
    let err = d.hand_off(Some(CODEX)).await.unwrap_err();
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
    d.turns(1).await;
    d.send("two").await;
    d.turns(2).await;
    let now = d.thread();
    assert_eq!((now.harness.as_str(), now.low), (CLAUDE, None));
    // The other agent isn't even asked.
    let sent = d.log();
    assert!(!sent.iter().any(|l| l.contains("codex")), "{sent:?}");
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
    let turns: Vec<String> = d.log().into_iter().filter(|l| l.contains('(')).collect();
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
    // Going back takes it all away.
    d.ask(Request::SetThreadHarness {
        thread_id: d.thread.clone(),
        harness: HarnessId(CLAUDE.into()),
        model: None,
        effort: None,
    })
    .await
    .unwrap();
    assert!(!d.thread().ran_low);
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
        let turns: Vec<String> = d.log().into_iter().filter(|l| l.contains('(')).collect();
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
        assert_eq!(d.core.resume_due(now_ms() + 100 * 3_600_000), None);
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

#[tokio::test]
async fn an_agent_that_would_not_keep_to_the_mode_is_not_taken_without_a_question() {
    let agents = [(CLAUDE, Some(96.0)), (OPENCODE, Some(1.0))];
    for when_low in ["most_left", OPENCODE] {
        let d = desk(when_low, &agents, |_| {}).await;
        d.send("one").await;
        d.until(|t, _| t.low.is_some()).await;
        let now = d.thread();
        assert_eq!(now.harness.as_str(), CLAUDE);
        assert_eq!(now.low.unwrap().others, [other(OPENCODE, Some(99))]);
    }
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
                            let resets_at_ms = Some(now_ms() - 1);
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
    let long = told(&[asked(&"é".repeat(100_000)), asked(&"word ".repeat(100_000))]);
    assert_eq!(long.asked.chars().count(), 241);
    assert_eq!(long.last.chars().count(), 241);
}
