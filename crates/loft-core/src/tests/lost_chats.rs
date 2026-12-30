// Added for Aere Agents.
//! An agent that no longer has a chat of its own (`thread/lost_chat.rs`).

use super::*;
use loft_harness::{HarnessEvent, SessionCommand, TurnInput};
use loft_protocol::{HandoffStrategy, NoticeLevel};

/// What the agents' programs say of it.
fn lost() -> HarnessEvent {
    loft_harness::lost_chat("no rollout found for thread id 1")
}

/// It says that a turn has begun before it looks for the chat, as some do.
fn finds_nothing() -> Vec<HarnessEvent> {
    vec![HarnessEvent::TurnStarted, lost()]
}

/// All an agent gets with a message.
fn told(input: &TurnInput) -> String {
    let before = input.handoff.as_ref().map_or("", |h| &h.inline);
    format!("{before} {}", input.text)
}

fn has_all(told: &str, said: &[&str]) {
    for said in said {
        assert!(told.contains(said), "{said}: {told}");
    }
}

impl PlayedSession {
    async fn message(&mut self) -> TurnInput {
        match self.command().await {
            SessionCommand::StartTurn(input) => input,
            _ => panic!("not a message"),
        }
    }
}

impl Played {
    /// The thread is at rest after so many turns.
    async fn after(&self, count: usize) {
        self.until(|t, turns| turns.len() == count && turn_done(t, turns))
            .await;
    }

    /// Sends `text` to an agent that starts for it and finishes it.
    async fn does(&mut self, text: &str, id: &str) -> (Option<String>, String) {
        let count = thread_snapshot(&self.core, &self.thread.id).1.len();
        self.send(text).await;
        let mut s = self.session().await;
        s.ready(id);
        let input = s.turn(vec![]).await;
        self.after(count + 1).await;
        (s.cfg.resume, told(&input))
    }

    fn lines(&self) -> Vec<String> {
        let line = |item: Item| match item.body {
            ItemBody::Notice { level, text } => {
                assert_eq!(level, NoticeLevel::Info);
                Some(text)
            }
            ItemBody::Handoff { strategy, .. } => Some(format!("{strategy:?}")),
            ItemBody::Error { text, .. } => panic!("{text}"),
            _ => None,
        };
        let items = thread_snapshot(&self.core, &self.thread.id).2;
        items.into_iter().filter_map(line).collect()
    }
}

const LINE: &str = "Codex doesn't have this chat any more, so it carries on in a new session.";

#[tokio::test]
async fn a_lost_chat_goes_on_in_a_new_session_that_knows_what_was_said() {
    let mut p = Played::new(SOON, |_| {}).await;
    p.does("Paint the shed green", "first").await;
    p.send("And the door?").await;
    let mut s = p.session().await;
    assert_eq!(s.cfg.resume.as_deref(), Some("first"));
    s.message().await;
    s.says(finds_nothing());

    let mut s = p.session().await;
    assert_eq!((&s.cfg.resume, &s.cfg.fork_from), (&None, &None));
    s.ready("second");
    let input = s.turn(vec![]).await;
    assert!(input.text.contains("And the door?"), "{input:?}");
    let told = format!("{:?}", input.handoff);
    assert!(told.contains("Paint the shed green"), "{told}");
    assert!(!told.contains("And the door?"), "{told}");
    p.after(2).await;
    assert_eq!(p.lines(), [LINE]);
    let (_, turns, items, _) = thread_snapshot(&p.core, &p.thread.id);
    assert_eq!(turns[1].status, TurnStatus::Completed);
    let is_theirs = |i: &&Item| matches!(i.body, ItemBody::UserMessage { .. });
    assert_eq!(items.iter().filter(is_theirs).count(), 2);

    // From then on it has it all, and is told nothing twice.
    let (resume, told) = p.does("And the roof?", "second").await;
    assert_eq!(resume.as_deref(), Some("second"));
    assert!(!told.contains("shed"), "{told}");
    assert_eq!(p.lines(), [LINE]);
}

/// It said so when it was only asked something: the next message brings it,
/// also after the engine has started anew.
#[tokio::test]
async fn a_chat_found_lost_without_a_message_brings_it_with_the_next() {
    let mut p = Played::new(SOON, |_| {}).await;
    p.does("Paint the shed green", "first").await;
    let s = p.asked_status().await;
    assert_eq!(s.cfg.resume.as_deref(), Some("first"));
    s.says(vec![lost()]);
    p.until(|t, _| t.native_session_id.is_none()).await;
    p.restart().await;
    let (resume, told) = p.does("And the door?", "second").await;
    assert_eq!(resume, None);
    assert!(told.contains("Paint the shed green"), "{told}");
    assert_eq!(p.lines(), [LINE]);
}

/// Until an answer came, it doesn't have it.
#[tokio::test]
async fn a_new_session_that_fails_is_told_again() {
    let mut p = Played::new(SOON, |_| {}).await;
    p.does("Paint the shed green", "first").await;
    p.send("And the door?").await;
    let mut s = p.session().await;
    s.message().await;
    s.says(finds_nothing());
    let mut s = p.session().await;
    s.message().await;
    s.says(vec![HarnessEvent::TurnCompleted {
        status: TurnStatus::Failed,
        usage: None,
        error: None,
    }]);
    p.after(2).await;
    let (resume, told) = p.does("And the roof?", "third").await;
    assert_eq!(resume, None);
    assert!(told.contains("Paint the shed green"), "{told}");
}

#[tokio::test]
async fn a_stopped_message_to_a_lost_chat_does_not_go_on() {
    let mut p = Played::new(NEVER, |_| {}).await;
    p.send("Paint the shed green").await;
    let mut s = p.session().await;
    s.ready("first");
    s.turn(vec![]).await;
    p.after(1).await;
    p.restart().await;
    p.send("And the door?").await;
    let mut s = p.session().await;
    s.message().await;
    let stop = Request::Interrupt {
        thread_id: p.thread.id.clone(),
    };
    p.core.handle(stop).await.unwrap();
    s.says(finds_nothing());
    p.after(2).await;
    let turns = thread_snapshot(&p.core, &p.thread.id).1;
    assert_eq!(turns[1].status, TurnStatus::Interrupted);
    assert!(p.sessions.try_recv().is_err());
    // It doesn't count as told: the next message brings it all.
    let (resume, told) = p.does("And the roof?", "second").await;
    assert_eq!(resume, None);
    has_all(&told, &["Paint the shed green", "And the door?"]);
}

/// The fork never got its copy: it brings what was said there.
#[tokio::test]
async fn a_fork_of_a_lost_chat_brings_what_was_said() {
    let mut p = Played::new(NEVER, |_| {}).await;
    p.send("Paint the shed green").await;
    let mut s = p.session().await;
    s.ready("first");
    s.turn(vec![]).await;
    p.after(1).await;
    let fork = fork_of(&p).await;
    let send = says(&fork.id, "And the door?", None);
    p.core.handle(send).await.unwrap();
    let mut s = p.session().await;
    assert_eq!(s.cfg.fork_from.as_deref(), Some("first"));
    s.message().await;
    s.says(finds_nothing());
    let mut s = p.session().await;
    assert_eq!((&s.cfg.resume, &s.cfg.fork_from), (&None, &None));
    s.ready("second");
    let all = told(&s.turn(vec![]).await);
    has_all(&all, &["Paint the shed green", "And the door?"]);
    wait_for(&p.core, &fork.id, turn_done).await;
    // The one it is from has lost nothing.
    assert_eq!(p.now().native_session_id.as_deref(), Some("first"));
}

/// Back with an agent that has no more than its name in the chat, it is told
/// all of it, not only what the other did.
#[tokio::test]
async fn an_agent_that_comes_back_to_a_lost_chat_is_told_all() {
    let mut p = Played::new(SOON, |_| {}).await;
    p.does("Paint the shed green", "first").await;
    p.run_with(HarnessId::CLAUDE).await;
    p.does("Only the roof", "other").await;
    p.run_with(HarnessId::CODEX).await;
    p.send("And the door?").await;
    let mut s = p.session().await;
    assert_eq!(s.cfg.resume.as_deref(), Some("first"));
    let first = told(&s.message().await);
    assert!(!first.contains("shed"), "{first}");
    let (full, delta) = (
        format!("{:?}", HandoffStrategy::Full),
        format!("{:?}", HandoffStrategy::Delta),
    );
    assert_eq!(p.lines(), [full.clone(), delta]);
    s.says(finds_nothing());
    let mut s = p.session().await;
    s.ready("second");
    let all = told(&s.turn(vec![]).await);
    has_all(
        &all,
        &["Paint the shed green", "Only the roof", "And the door?"],
    );
    p.after(3).await;
    assert_eq!(p.lines(), [full.clone(), full, LINE.into()]);
}
