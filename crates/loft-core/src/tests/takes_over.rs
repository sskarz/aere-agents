// Added for Aere Agents.
//! Another agent is picked while one works (`thread/takes_over.rs`).

use super::*;
use loft_harness::{HarnessEvent, SessionCommand};
use tokio::task::JoinHandle;

fn words(id: &str, text: &str) -> HarnessEvent {
    let body = ItemBody::AssistantMessage { text: text.into() };
    HarnessEvent::ItemStarted {
        native_id: id.into(),
        body,
        parent: None,
    }
}

type Picked = JoinHandle<Result<Response, ErrorBody>>;

/// Codex works on "Paint the shed", and has said something.
async fn at_work() -> (Played, PlayedSession) {
    at_work_with(NEVER).await
}

/// It has `last_words` to end by itself.
async fn at_work_with(last_words: Duration) -> (Played, PlayedSession) {
    let mut p = Played::new(NEVER, |o| o.last_words = last_words).await;
    p.send("Paint the shed").await;
    let mut s = p.session().await;
    s.ready("first");
    assert!(matches!(s.command().await, SessionCommand::StartTurn(_)));
    let half = words("half", "Half of it is green");
    s.says(vec![HarnessEvent::TurnStarted, half]);
    let is_there = |p: &Played| {
        let items = thread_snapshot(&p.core, &p.thread.id).2;
        (items.iter()).any(|i| matches!(i.body, ItemBody::AssistantMessage { .. }))
    };
    p.until(|_, _| is_there(&p)).await;
    (p, s)
}

/// The answer comes once the other one has the thread.
fn picks(p: &Played, agent: &str) -> Picked {
    let pick = Request::SetThreadHarness {
        thread_id: p.thread.id.clone(),
        harness: HarnessId(agent.into()),
        model: None,
        effort: None,
    };
    let core = p.core.clone();
    tokio::spawn(async move { core.handle(pick).await })
}

async fn has_it(picked: Picked) -> String {
    let picked = tokio::time::timeout(Duration::from_secs(60), picked).await;
    match picked.expect("an answer").unwrap().unwrap() {
        Response::Thread { thread } => thread.harness.0,
        other => panic!("{other:?}"),
    }
}

fn stopped() -> HarnessEvent {
    HarnessEvent::TurnCompleted {
        status: TurnStatus::Interrupted,
        usage: None,
        error: None,
    }
}

/// The list of agents was closed.
async fn done_choosing(p: &Played) {
    let goes_on = Request::HandOff {
        thread_id: p.thread.id.clone(),
        to: Some(p.now().harness),
    };
    p.core.handle(goes_on).await.unwrap();
}

#[tokio::test]
async fn the_picked_agent_goes_on_with_what_the_other_was_at() {
    let (mut p, mut s) = at_work().await;
    let picked = picks(&p, HarnessId::CLAUDE);
    assert!(matches!(s.command().await, SessionCommand::Interrupt));
    assert_eq!(p.now().harness.as_str(), HarnessId::CODEX);
    s.says(vec![words("last", "The ladder is out"), stopped()]);
    assert_eq!(has_it(picked).await, HarnessId::CLAUDE);
    done_choosing(&p).await;
    // Two never work at once.
    s.is_ended().await;
    assert!(p.sessions.try_recv().is_err());
    drop(s);
    let mut s = p.session().await;
    s.ready("other");
    let input = s.turn(vec![]).await;
    let told = input.handoff.expect("what was said").inline;
    assert!(told.contains("Paint the shed"), "{told}");
    assert!(told.contains("Half of it is green"), "{told}");
    assert!(told.contains("The ladder is out"), "{told}");
    p.until(|_, turns| turns.len() == 2 && turns[1].status == TurnStatus::Completed)
        .await;
    let turns = thread_snapshot(&p.core, &p.thread.id).1;
    assert_eq!(turns[0].status, TurnStatus::Interrupted);
}

#[tokio::test]
async fn the_latest_pick_counts() {
    // Another one, and back to the one that works.
    for (then, resumes) in [
        (HarnessId::OPENCODE, None),
        (HarnessId::CODEX, Some("first")),
    ] {
        let (mut p, mut s) = at_work().await;
        let first = picks(&p, HarnessId::CLAUDE);
        assert!(matches!(s.command().await, SessionCommand::Interrupt));
        let latest = picks(&p, then);
        // (Answered at once, so the other one has arrived.)
        assert_eq!(has_it(first).await, HarnessId::CODEX);
        s.says(vec![stopped()]);
        assert_eq!(has_it(latest).await, then);
        tokio::join!(p.restart(), async {
            s.is_ended().await;
            drop(s);
        });
        p.send("Go on").await;
        let s = p.session().await;
        assert_eq!(p.now().harness.as_str(), then);
        assert_eq!(s.cfg.resume.as_deref(), resumes);
    }
}

#[tokio::test]
async fn an_agent_that_does_not_stop_is_ended() {
    let (p, mut s) = at_work_with(Duration::ZERO).await;
    let picked = picks(&p, HarnessId::CLAUDE);
    assert!(matches!(s.command().await, SessionCommand::Interrupt));
    s.is_ended().await;
    drop(s);
    assert_eq!(has_it(picked).await, HarnessId::CLAUDE);
    let turns = thread_snapshot(&p.core, &p.thread.id).1;
    assert_eq!(turns[0].status, TurnStatus::Interrupted);
}

#[tokio::test]
async fn what_an_agent_left_running_ends_with_it() {
    let (p, mut s) = at_work().await;
    let build = HarnessEvent::BackgroundTasks(vec!["a build".into()]);
    s.says(vec![build, completed()]);
    p.until(|t, turns| turn_done(t, turns) && !t.waiting_on.is_empty())
        .await;
    let picked = picks(&p, HarnessId::CLAUDE);
    s.is_ended().await;
    drop(s);
    assert_eq!(has_it(picked).await, HarnessId::CLAUDE);
    assert!(p.now().waiting_on.is_empty());
}

/// What was said meanwhile goes to the agent that has the chat then.
#[tokio::test]
async fn a_message_in_line_goes_to_the_picked_agent() {
    let (mut p, mut s) = at_work().await;
    let says = says(&p.thread.id, "And the door", None);
    p.core.handle(says).await.unwrap();
    let picked = picks(&p, HarnessId::CLAUDE);
    assert!(matches!(s.command().await, SessionCommand::Interrupt));
    s.says(vec![stopped()]);
    has_it(picked).await;
    done_choosing(&p).await;
    drop(s);
    let mut s = p.session().await;
    s.ready("other");
    s.turn(vec![]).await;
    assert!(s.turn(vec![]).await.text.contains("And the door"));
}

/// One that isn't there stops nobody, and nor does a device's: a turn may have
/// begun since it looked.
#[tokio::test]
async fn a_pick_that_is_refused_stops_nothing() {
    let (p, mut s) = at_work().await;
    assert!(picks(&p, "nobody").await.unwrap().is_err());
    let claude = HarnessId(HarnessId::CLAUDE.into());
    let pick = Request::SetThreadHarness {
        thread_id: p.thread.id.clone(),
        harness: claude,
        model: None,
        effort: None,
    };
    let from_afar = p.core.handle_device(pick, p._dir.path()).await;
    assert_eq!(from_afar.unwrap_err().code, ErrorCode::Conflict);
    assert!(s.told_nothing());
    assert_eq!(p.now().harness.as_str(), HarnessId::CODEX);
}
