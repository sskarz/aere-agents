//! What an agent's own reviewer held back, with the scripted agent: `held:x`
//! in a message has its reviewer refuse the command `x`.

use super::held::MAX_HELD;
use crate::tests::{new_thread, thread_snapshot, wait_for};
use crate::{Core, CoreOptions};
use loft_harness::fake::FakeHarness;
use loft_harness::{Capabilities, Harness, SessionConfig, SessionHandle};
use loft_protocol::{
    DecisionKind, HELD, HarnessId, ItemBody, MessageFrom, Request, RequestId, RequestStatus,
    RuntimeRequest, ThreadId, ThreadStatus, TurnStatus,
};
use loft_store::Store;
use std::path::Path;
use std::sync::Arc;

const OTHER: &str = "other";

/// The same agent under another name.
struct Other;

impl Harness for Other {
    fn id(&self) -> HarnessId {
        HarnessId(OTHER.into())
    }

    fn capabilities(&self) -> Capabilities {
        FakeHarness.capabilities()
    }

    fn open_session(&self, cfg: SessionConfig) -> anyhow::Result<SessionHandle> {
        FakeHarness.open_session(cfg)
    }
}

struct Room {
    core: Arc<Core>,
    dir: tempfile::TempDir,
    id: ThreadId,
}

fn core(dir: &Path) -> Arc<Core> {
    Core::new(
        Store::open(&dir.join("db.sqlite")).unwrap(),
        vec![Arc::new(FakeHarness), Arc::new(Other)],
        CoreOptions {
            secrets_dir: dir.join("secrets"),
            ..Default::default()
        },
    )
}

impl Room {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let core = core(dir.path());
        let id = new_thread(&core, dir.path()).await.id;
        Self { core, dir, id }
    }

    async fn say(&self, text: &str) {
        let turns = thread_snapshot(&self.core, &self.id).1.len();
        let message = Request::SendMessage {
            thread_id: self.id.clone(),
            text: text.into(),
            attachments: vec![],
        };
        self.core.handle(message).await.unwrap();
        self.done(turns + 1).await;
    }

    /// `turns` turns have run, and nothing does now.
    async fn done(&self, turns: usize) {
        wait_for(&self.core, &self.id, |thread, all| {
            all.len() == turns
                && all.iter().all(|t| t.status.is_terminal())
                && thread.status == ThreadStatus::Idle
        })
        .await;
    }

    fn requests(&self) -> Vec<RuntimeRequest> {
        thread_snapshot(&self.core, &self.id).3
    }

    fn open(&self) -> Vec<RuntimeRequest> {
        let mut open = self.requests();
        open.retain(|r| r.status == RequestStatus::Open);
        open
    }

    async fn answer(&self, id: &RequestId, decision: DecisionKind) -> bool {
        let answer = Request::RespondRequest {
            thread_id: self.id.clone(),
            request_id: id.clone(),
            decision,
            reply: None,
        };
        self.core.handle(answer).await.is_ok()
    }

    /// What was written to the agent, by whom, and what it said.
    fn talk(&self) -> Vec<(Option<MessageFrom>, String)> {
        let items = thread_snapshot(&self.core, &self.id).2;
        let said = |item: loft_protocol::Item| match item.body {
            ItemBody::UserMessage { text, from, .. } => Some((from, text)),
            ItemBody::AssistantMessage { text } => Some((None, text)),
            _ => None,
        };
        items.into_iter().filter_map(said).collect()
    }
}

#[tokio::test]
async fn what_was_held_back_waits_without_the_turn_and_is_allowed_once() {
    let room = Room::new().await;
    room.say("held:push").await;
    // The agent went on: its turn is over, and the card is still there.
    let [held] = &room.open()[..] else {
        panic!("{:?}", room.requests())
    };
    assert!(held.is_held() && held.holds_no_turn() && held.item_id.is_none());
    assert_eq!(held.options, [DecisionKind::AllowOnce, DecisionKind::Deny]);
    let turns = thread_snapshot(&room.core, &room.id).1;
    assert_eq!(turns[0].status, TurnStatus::Completed);

    // Only what the card offers.
    assert!(!room.answer(&held.id, DecisionKind::AllowSession).await);
    assert!(room.answer(&held.id, DecisionKind::AllowOnce).await);
    room.done(2).await;
    let talk = room.talk();
    let go_ahead = super::held::GO_AHEAD;
    assert_eq!(talk[2], (Some(MessageFrom::Allowed), go_ahead.to_owned()));
    // In the person's name, and with what the agent needs to hear of it.
    let heard = &talk[3].1;
    assert!(
        heard.starts_with(&format!("echo: {go_ahead} (allowed: ")),
        "{heard}"
    );
    assert!(heard.contains(r#""command":"push""#), "{heard}");
    // What it was told isn't kept, nor told again; and a second yes is none.
    assert_eq!(room.requests()[0].detail[HELD], true);
    assert!(!room.answer(&held.id, DecisionKind::AllowOnce).await);
    room.say("and now").await;
    assert_eq!(room.talk()[5].1, "echo: and now");
}

#[tokio::test]
async fn a_no_says_nothing_to_the_agent() {
    let room = Room::new().await;
    room.say("held:push").await;
    let held = room.open().remove(0);
    assert!(room.answer(&held.id, DecisionKind::Deny).await);
    assert!(room.open().is_empty());
    room.say("and now").await;
    let talk = room.talk();
    assert_eq!(talk.len(), 4, "{talk:?}");
    assert_eq!(talk[3].1, "echo: and now");
}

#[tokio::test]
async fn the_persons_next_message_ends_them() {
    let room = Room::new().await;
    room.say("held:push").await;
    let held = room.open().remove(0);
    room.say("never mind").await;
    assert!(room.open().is_empty());
    assert_eq!(room.requests()[0].status, RequestStatus::Expired);
    assert!(!room.answer(&held.id, DecisionKind::AllowOnce).await);
}

#[tokio::test]
async fn the_same_step_has_one_card_and_there_are_not_too_many() {
    let room = Room::new().await;
    room.say("held:push held:push").await;
    assert_eq!(room.open().len(), 1);
    room.say("held:a held:b held:c held:d held:e held:f held:g")
        .await;
    let titles: Vec<String> = room.open().into_iter().map(|r| r.title).collect();
    assert_eq!(titles.len(), MAX_HELD, "{titles:?}");
    assert!(titles.contains(&"Shell: g".to_owned()), "{titles:?}");
    assert!(!titles.contains(&"Shell: a".to_owned()), "{titles:?}");
}

/// It waits for the person, not for a program; and a yes that nobody could
/// pass on yet isn't lost.
#[tokio::test]
async fn a_card_outlives_a_restart() {
    let room = Room::new().await;
    room.say("held:push").await;
    let held = room.open().remove(0);
    let again = Room {
        core: core(room.dir.path()),
        dir: room.dir,
        id: room.id.clone(),
    };
    again.core.recover().unwrap();
    assert_eq!(again.open().len(), 1);
    assert!(again.answer(&held.id, DecisionKind::AllowOnce).await);
    again.done(2).await;
    let talk = again.talk();
    assert!(talk[3].1.contains("(allowed: "), "{talk:?}");
}

#[tokio::test]
async fn another_agent_is_not_asked_about_it() {
    let room = Room::new().await;
    room.say("held:push").await;
    let switch = Request::SetThreadHarness {
        thread_id: room.id.clone(),
        harness: HarnessId(OTHER.into()),
        model: None,
        effort: None,
    };
    room.core.handle(switch).await.unwrap();
    assert!(room.open().is_empty());
}
