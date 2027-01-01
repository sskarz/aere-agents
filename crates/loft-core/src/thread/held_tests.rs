// Added for Aere Agents.
//! What an agent's own reviewer held back, with the scripted agent: `held:x`
//! in a message has its reviewer refuse the command `x`.

use super::{
    Outgoing, ThreadCmd,
    held::{MAX_HELD, cut_off},
};
use crate::tests::{new_thread, thread_snapshot, wait_for};
use crate::{Core, CoreOptions};
use loft_harness::fake::FakeHarness;
use loft_harness::{
    Brought, Capabilities, Harness, HarnessEvent, SessionCommand, SessionConfig, SessionHandle,
};
use loft_protocol::{
    DecisionKind, Event, HELD, HarnessId, ItemBody, MessageFrom, PermissionMode, QueuedMessage,
    Request, RequestId, RequestStatus, Response, RuntimeRequest, Snapshot, ThreadId, ThreadStatus,
    Topic, Turn, TurnId, TurnStatus,
};
use loft_store::Store;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

const OTHER: &str = "other";
/// With this file in its folder, the other agent may not begin unasked.
const ASKS: &str = "asks";
/// With this one it hears nothing.
const DEAF: &str = "deaf";
/// With this one it ends at the first message, before that has gone out.
const ENDS: &str = "ends";
/// With this one it ends too, once more is written into that turn.
const ENDS_LATER: &str = "ends later";
/// With this one it ends right after it was told what is allowed.
const TOLD: &str = "told";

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
        if cfg.cwd.join(DEAF).exists() {
            return Ok(SessionHandle::pair().0);
        }
        let is_told = cfg.cwd.join(TOLD).exists();
        let is_later = cfg.cwd.join(ENDS_LATER).exists();
        if is_told || is_later || cfg.cwd.join(ENDS).exists() {
            let (handle, mut ends) = SessionHandle::pair();
            tokio::spawn(async move {
                while let Some(command) = ends.commands.recv().await {
                    match command {
                        SessionCommand::StartTurn(input) => {
                            // Codex says so before anything goes to it.
                            ends.emit(HarnessEvent::TurnStarted);
                            if is_told {
                                ends.emit(HarnessEvent::ToldAllowed(input.allowed));
                            }
                            if !is_later {
                                break;
                            }
                        }
                        SessionCommand::Steer(_) | SessionCommand::Shutdown => break,
                        _ => {}
                    }
                }
            });
            return Ok(handle);
        }
        FakeHarness.open_session(cfg)
    }

    fn project_files(&self, cwd: &Path, _env: &HashMap<String, String>) -> Vec<Brought> {
        let hook = Brought {
            file: ASKS.into(),
            name: "hook".into(),
            what: "serve".into(),
            whole: Some("serve".into()),
            is_cut: false,
        };
        let asks = cwd.join(ASKS).exists();
        asks.then_some(hook).into_iter().collect()
    }

    fn leaves_out(&self, _brought: &[Brought]) -> bool {
        false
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
            chats_dir: dir.join("chats"),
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

    /// Aere is started again.
    fn again(self) -> Self {
        let core = core(self.dir.path());
        core.recover().unwrap();
        Self { core, ..self }
    }

    /// Another chat, outside projects.
    async fn chat(mut self) -> Self {
        let harness = HarnessId(HarnessId::FAKE.into());
        let new = self
            .core
            .handle(Request::CreateChat {
                harness,
                folder: None,
                own_copy: false,
            })
            .await;
        let Ok(Response::Thread { thread }) = new else {
            panic!("{new:?}")
        };
        self.id = thread.id;
        self
    }

    /// Whether the message of `turn` was sent again.
    async fn retry(&self, turn: &Turn) -> bool {
        let retry = Request::RetryTurn {
            thread_id: self.id.clone(),
            turn_id: turn.id.clone(),
        };
        self.core.handle(retry).await.is_ok()
    }

    fn folder(&self) -> std::path::PathBuf {
        thread_snapshot(&self.core, &self.id).0.cwd.into()
    }

    async fn other(&self) {
        let switch = Request::SetThreadHarness {
            thread_id: self.id.clone(),
            harness: HarnessId(OTHER.into()),
            model: None,
            effort: None,
        };
        self.ask(switch).await;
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
                && matches!(thread.status, ThreadStatus::Idle | ThreadStatus::Error)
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

    async fn allow(&self, at: usize) {
        let held = &self.requests()[at];
        assert!(self.answer(&held.id, DecisionKind::AllowOnce).await);
    }

    /// The yes to that one goes to the agent's session.
    async fn allow_and_send(&self, at: usize) {
        self.allow(at).await;
        let is_sent = |_: &_, _: &_| self.requests()[at].detail[HELD] == true;
        wait_for(&self.core, &self.id, is_sent).await;
    }

    async fn ask(&self, request: Request) {
        self.core.handle(request).await.unwrap();
    }

    fn line(&self) -> Vec<QueuedMessage> {
        let topic = Topic::Thread(self.id.clone());
        match self.core.snapshot(&topic).unwrap() {
            Snapshot::Thread { queue, .. } => queue,
            _ => panic!("not a thread"),
        }
    }

    /// A turn runs, slowly, and its steps `held` were held back.
    async fn at_work(&self, held: &str) {
        let text = format!("slow {held} one two three four five six seven eight");
        let message = Request::SendMessage {
            thread_id: self.id.clone(),
            text,
            attachments: vec![],
        };
        self.ask(message).await;
        let count = held.matches("held:").count();
        wait_for(&self.core, &self.id, |_, _| self.open().len() == count).await;
    }

    /// What the agent said that it was told is allowed, in all.
    fn heard(&self) -> String {
        let said = self.talk().into_iter().map(|(_, text)| text);
        said.filter(|text| text.contains("(allowed: ")).collect()
    }

    /// The agent wasn't told of a yes, and won't be.
    async fn heard_nothing(&self) {
        assert_eq!(self.line(), []);
        self.say("and now").await;
        assert_eq!(self.heard(), "");
        let mut kept = self.requests();
        kept.retain(RuntimeRequest::is_held);
        assert!(kept.iter().all(|r| r.detail[HELD] == true), "{kept:?}");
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
    let again = room.again();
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
    room.other().await;
    assert!(room.open().is_empty());
}

#[tokio::test]
async fn a_yes_is_for_its_own_card() {
    let room = Room::new().await;
    room.say("held:push held:wipe").await;
    room.allow(0).await;
    room.done(2).await;
    let heard = room.heard();
    assert!(heard.contains(r#""command":"push""#), "{heard}");
    assert!(!heard.contains("wipe"), "{heard}");
    // The other is still the person's to answer.
    let open = room.open();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].title, "Shell: wipe");
}

#[tokio::test]
async fn a_yes_in_a_running_turn_waits_for_its_end() {
    let room = Room::new().await;
    room.at_work("held:push held:pull").await;
    room.allow(0).await;
    let first = room.line()[0].queued_at_ms;
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    room.allow(1).await;
    // One message speaks for both, as new as the second.
    let line = room.line();
    assert_eq!(line.len(), 1, "{line:?}");
    assert!(line[0].queued_at_ms > first);
    assert_eq!(line[0].from, Some(MessageFrom::Allowed));
    room.done(2).await;
    let heard = room.heard();
    assert!(heard.contains("push") && heard.contains("pull"), "{heard}");
}

#[tokio::test]
async fn a_yes_can_go_into_the_running_turn() {
    let room = Room::new().await;
    room.at_work("held:push").await;
    room.allow(0).await;
    let now = Request::SendQueued {
        thread_id: room.id.clone(),
        id: room.line()[0].id,
    };
    room.ask(now).await;
    room.done(1).await;
    let heard = room.heard();
    assert!(
        heard.starts_with("heard: ") && heard.contains("push"),
        "{heard}"
    );
}

/// Another message is no leave for what the person allowed.
#[tokio::test]
async fn a_yes_goes_only_with_its_own_message() {
    let room = Room::new().await;
    room.at_work("held:push").await;
    room.allow(0).await;
    let steer = Request::Steer {
        thread_id: room.id.clone(),
        text: "wait".into(),
        attachments: vec![],
        reply: None,
    };
    room.ask(steer).await;
    room.done(2).await;
    let talk = room.talk();
    let told = |what: &str| talk.iter().find(|(_, text)| text.contains(what)).unwrap();
    assert_eq!(told("heard: wait").1, "heard: wait");
    assert!(room.heard().contains("push"));
}

#[tokio::test]
async fn a_yes_can_be_taken_out_of_the_line() {
    let room = Room::new().await;
    room.at_work("held:push").await;
    room.allow(0).await;
    let out = Request::Dequeue {
        thread_id: room.id.clone(),
        id: room.line()[0].id,
    };
    room.ask(out).await;
    room.done(1).await;
    room.heard_nothing().await;
}

#[tokio::test]
async fn stop_takes_a_yes_back() {
    let room = Room::new().await;
    room.at_work("held:push").await;
    room.allow(0).await;
    let stop = Request::Interrupt {
        thread_id: room.id.clone(),
    };
    room.ask(stop).await;
    room.done(1).await;
    room.heard_nothing().await;
}

/// What was said ahead of the agent's message, and rests with it after a turn
/// that failed, goes once the person says yes again.
#[tokio::test]
async fn another_yes_starts_what_a_failed_turn_left_in_line() {
    let room = Room::new().await;
    room.at_work("held:push held:pull fail").await;
    room.allow(0).await;
    room.done(1).await;
    assert_eq!(room.line().len(), 1);
    room.allow(1).await;
    room.done(2).await;
    let heard = room.heard();
    assert!(heard.contains("push") && heard.contains("pull"), "{heard}");
}

/// The app goes on by itself after a usage limit: the person said nothing.
#[tokio::test]
async fn going_on_after_a_limit_leaves_the_cards() {
    let room = Room::new().await;
    room.say("held:push held:pull limit:3600").await;
    let limit = thread_snapshot(&room.core, &room.id).0.limit.unwrap();
    let on = Request::ResumeAtReset {
        thread_id: room.id.clone(),
        on: true,
    };
    room.ask(on).await;
    let resets = limit.resets_at_ms.unwrap();
    assert_eq!(room.core.resume_due(resets + 60_000), None);
    room.done(2).await;
    assert_eq!(room.open().len(), 2);
    room.allow(0).await;
    room.done(3).await;
    assert!(room.heard().contains("push"));
}

/// The agent never began with its message: the yes doesn't join a later one.
#[tokio::test]
async fn a_yes_ends_with_a_turn_that_never_began() {
    let room = Room::new().await;
    room.other().await;
    room.say("held:push held:pull").await;
    std::fs::write(room.dir.path().join(ASKS), "").unwrap();
    // Started again, it has to ask first.
    let room = room.again();
    room.allow(0).await;
    wait_for(&room.core, &room.id, |_, _| room.open().len() == 2).await;
    let asked = room.open().into_iter().find(|r| !r.is_held()).unwrap();
    assert!(room.answer(&asked.id, DecisionKind::Deny).await);
    room.done(2).await;
    std::fs::remove_file(room.dir.path().join(ASKS)).unwrap();
    room.allow(1).await;
    room.done(3).await;
    let heard = room.heard();
    assert!(heard.contains("pull") && !heard.contains("push"), "{heard}");
}

/// Aere ended before the agent heard the yes: it waits in line with its
/// message, and where nothing waits the card is back.
#[tokio::test]
async fn a_yes_that_was_cut_off_is_not_lost() {
    let room = Room::new().await;
    room.other().await;
    room.say("held:push held:pull").await;
    std::fs::write(room.dir.path().join(ASKS), "").unwrap();
    let room = room.again();
    room.allow(0).await;
    wait_for(&room.core, &room.id, |_, _| room.open().len() == 2).await;
    std::fs::remove_file(room.dir.path().join(ASKS)).unwrap();
    let room = room.again();
    let line = room.line();
    assert_eq!(line.len(), 1, "{line:?}");
    let turn = TurnId::new();
    assert_eq!(cut_off(&turn, room.requests(), &line), []);
    let [Event::RequestOpened { request }] = &cut_off(&turn, room.requests(), &[])[..] else {
        panic!("{:?}", room.requests())
    };
    assert_eq!(request.title, "Shell: push");
    assert_eq!(
        (request.status, request.decision),
        (RequestStatus::Open, None)
    );

    room.allow(1).await;
    room.done(3).await;
    let heard = room.heard();
    assert!(heard.contains("push") && heard.contains("pull"), "{heard}");
}

/// The agent couldn't be told: the person can say it again.
#[tokio::test]
async fn a_yes_the_agent_never_heard_is_asked_for_again() {
    for never_hears in [DEAF, ENDS] {
        let room = Room::new().await;
        room.other().await;
        room.say("held:push").await;
        std::fs::write(room.dir.path().join(never_hears), "").unwrap();
        let room = room.again();
        room.allow(0).await;
        room.done(2).await;
        let unheard = thread_snapshot(&room.core, &room.id).1.remove(1);
        assert_eq!(unheard.status, TurnStatus::Failed);
        assert_eq!(room.open().len(), 1, "{never_hears}");
        std::fs::remove_file(room.dir.path().join(never_hears)).unwrap();
        // Not told of a yes that nobody has given again.
        assert!(!room.retry(&unheard).await);
        room.allow(0).await;
        room.done(3).await;
        assert!(room.heard().contains("push"));
    }
}

/// After a no to what is asked again, trying once more tells of no yes.
#[tokio::test]
async fn a_no_to_what_is_asked_again_stays_one() {
    let room = Room::new().await;
    room.other().await;
    room.say("held:push").await;
    std::fs::write(room.dir.path().join(ENDS), "").unwrap();
    let room = room.again();
    room.allow(0).await;
    room.done(2).await;
    let unheard = thread_snapshot(&room.core, &room.id).1.remove(1);
    std::fs::remove_file(room.dir.path().join(ENDS)).unwrap();
    assert!(room.answer(&room.open()[0].id, DecisionKind::Deny).await);
    assert!(!room.retry(&unheard).await);
    room.done(2).await;
    room.heard_nothing().await;
}

/// Taking one yes back leaves the one that is on its way.
#[tokio::test]
async fn a_yes_on_its_way_stays_when_the_next_is_taken_back() {
    let room = Room::new().await;
    room.other().await;
    room.say("held:push held:pull").await;
    let flag = room.dir.path().join(ENDS_LATER);
    std::fs::write(&flag, "").unwrap();
    let room = room.again();
    room.allow_and_send(0).await;
    room.allow(1).await;
    let out = Request::Dequeue {
        thread_id: room.id.clone(),
        id: room.line()[0].id,
    };
    room.ask(out).await;
    let steer = Request::Steer {
        thread_id: room.id.clone(),
        text: "more".into(),
        attachments: vec![],
        reply: None,
    };
    room.ask(steer).await;
    room.done(2).await;
    std::fs::remove_file(flag).unwrap();
    let open = room.open();
    assert_eq!(open.len(), 1, "{open:?}");
    assert_eq!(open[0].title, "Shell: push");
    // Tried again, it is only what the person wrote.
    let failed = thread_snapshot(&room.core, &room.id).1.remove(1);
    assert!(room.retry(&failed).await);
    room.done(3).await;
    let talk = room.talk();
    assert_eq!(talk.last().unwrap().1, "echo: more", "{talk:?}");
}

#[tokio::test]
async fn a_no_that_stops_the_agent_takes_a_yes_back() {
    let room = Room::new().await;
    let ask = Request::SendMessage {
        thread_id: room.id.clone(),
        text: "held:push approve".into(),
        attachments: vec![],
    };
    room.ask(ask).await;
    wait_for(&room.core, &room.id, |_, _| room.open().len() == 2).await;
    let (held, asked): (Vec<_>, Vec<_>) = room.open().into_iter().partition(|r| r.is_held());
    assert!(room.answer(&held[0].id, DecisionKind::AllowOnce).await);
    assert_eq!(room.line().len(), 1);
    assert!(room.answer(&asked[0].id, DecisionKind::DenyAndStop).await);
    room.done(1).await;
    room.heard_nothing().await;
}

/// The same when it is the card about the project's files.
#[tokio::test]
async fn a_no_to_the_projects_files_takes_a_yes_back() {
    let room = Room::new().await;
    room.other().await;
    room.say("held:push held:pull").await;
    let flag = room.dir.path().join(ASKS);
    std::fs::write(&flag, "").unwrap();
    let room = room.again();
    room.allow(0).await;
    wait_for(&room.core, &room.id, |_, _| room.open().len() == 2).await;
    room.allow(1).await;
    let asked = room.open().into_iter().find(|r| !r.is_held()).unwrap();
    assert!(room.answer(&asked.id, DecisionKind::DenyAndStop).await);
    room.done(2).await;
    std::fs::remove_file(flag).unwrap();
    let stopped = &thread_snapshot(&room.core, &room.id).1[1];
    assert!(
        !room.retry(stopped).await,
        "it would tell of a yes taken back"
    );
    room.heard_nothing().await;
}

/// An agent's message waits for the person, whose yes had gone into it: the
/// message goes back in line without "Go ahead", and the card is back.
#[tokio::test]
async fn a_message_held_back_keeps_no_yes() {
    let room = Room::new().await;
    room.other().await;
    room.say("held:push").await;
    let flag = room.dir.path().join(ASKS);
    std::fs::write(&flag, "").unwrap();
    let room = room.again();
    let mode = |mode| Request::SetPermissionMode {
        thread_id: room.id.clone(),
        mode: Some(mode),
        id: None,
        agent: None,
    };
    room.ask(mode(PermissionMode::AskAll)).await;
    let by = thread_snapshot(&room.core, &room.id).0;
    let message = Outgoing {
        from: Some(MessageFrom::Coordinator),
        most: Some(crate::agent_limits::writer(&by)),
        ..Outgoing::typed("two".into(), vec![])
    };
    let told = room.core.thread_call(&room.id, |reply| ThreadCmd::Deliver {
        message,
        room: super::Room::Queue(5),
        step: None,
        reply,
    });
    told.await.unwrap();
    wait_for(&room.core, &room.id, |_, _| room.open().len() == 2).await;
    room.allow(0).await;
    let now = Request::SendQueued {
        thread_id: room.id.clone(),
        id: room.line()[0].id,
    };
    room.ask(now).await;
    assert_eq!(room.line(), []);
    room.ask(mode(PermissionMode::FullAccess)).await;
    let asked = room.open().into_iter().find(|r| !r.is_held()).unwrap();
    assert!(room.answer(&asked.id, DecisionKind::AllowOnce).await);
    room.done(2).await;
    let line = room.line();
    assert_eq!((line.len(), line[0].text.as_str()), (1, "two"));
    let open = room.open();
    assert!(open.len() == 1 && open[0].is_held(), "{open:?}");
    assert_eq!(room.heard(), "");
}

/// Aere is quit while the agent still starts: the yes goes with its message
/// when that goes again, and is asked for again when it doesn't.
#[tokio::test]
async fn a_yes_on_its_way_outlives_a_quit() {
    for is_chat in [false, true] {
        let mut room = Room::new().await;
        if is_chat {
            room = room.chat().await;
        }
        room.other().await;
        room.say("held:push").await;
        let flag = room.folder().join(ENDS_LATER);
        std::fs::write(&flag, "").unwrap();
        let room = room.again();
        room.allow_and_send(0).await;
        room.core.shutdown().await;
        std::fs::remove_file(flag).unwrap();
        let room = room.again();
        assert_eq!(room.line().is_empty(), is_chat);
        if is_chat {
            assert_eq!(room.open().len(), 1);
            room.allow(0).await;
        } else {
            assert_eq!(room.open(), []);
            let on = Request::SendMessage {
                thread_id: room.id.clone(),
                text: "go on".into(),
                attachments: vec![],
            };
            room.ask(on).await;
        }
        wait_for(&room.core, &room.id, |_, _| room.heard().contains("push")).await;
        assert_eq!(room.heard().matches("(allowed: ").count(), 1);
    }
}

/// The agent has the yes, whatever became of the turn: it isn't given twice.
#[tokio::test]
async fn a_yes_the_agent_has_is_not_asked_for_again() {
    let room = Room::new().await;
    room.other().await;
    room.say("held:push").await;
    std::fs::write(room.dir.path().join(TOLD), "").unwrap();
    let room = room.again();
    room.allow(0).await;
    room.done(2).await;
    let failed = thread_snapshot(&room.core, &room.id).1.remove(1);
    assert_eq!(failed.status, TurnStatus::Failed);
    assert_eq!(room.open(), []);
    std::fs::remove_file(room.dir.path().join(TOLD)).unwrap();
    assert!(
        room.retry(&failed).await,
        "its message still has to be heard"
    );
    room.done(3).await;
    assert_eq!(room.heard(), "");
}

/// Aere ended before the message went, and nothing gives it again.
#[tokio::test]
async fn a_yes_with_no_message_left_is_asked_for_again() {
    let room = Room::new().await.chat().await;
    room.other().await;
    room.say("held:push").await;
    std::fs::write(room.folder().join(ASKS), "").unwrap();
    let room = room.again();
    room.allow(0).await;
    wait_for(&room.core, &room.id, |_, _| room.open().len() == 1).await;
    std::fs::remove_file(room.folder().join(ASKS)).unwrap();
    let room = room.again();
    assert_eq!(room.line(), []);
    let open = room.open();
    assert!(open.len() == 1 && open[0].is_held(), "{open:?}");
}

/// Put away, the chat has no yes left in it.
#[tokio::test]
async fn a_yes_does_not_outlive_the_archive() {
    let room = Room::new().await;
    room.at_work("held:push").await;
    room.allow(0).await;
    assert_eq!(room.line().len(), 1);
    let thread_id = room.id.clone();
    room.ask(Request::ArchiveThread {
        thread_id: thread_id.clone(),
        force: true,
    })
    .await;
    room.ask(Request::UnarchiveThread { thread_id }).await;
    room.heard_nothing().await;
}

/// One message for all that is allowed by then, also the one of a turn that
/// is tried again.
#[tokio::test]
async fn a_retry_leaves_no_second_message() {
    let room = Room::new().await;
    room.say("held:push held:slow-fail held:pull").await;
    // The agent hears "slow" and "fail" in what it is told.
    room.allow(1).await;
    wait_for(&room.core, &room.id, |_, _| {
        room.requests()[1].detail[HELD] == true
    })
    .await;
    room.allow(2).await;
    room.done(2).await;
    let failed = thread_snapshot(&room.core, &room.id).1.remove(1);
    assert_eq!(failed.status, TurnStatus::Failed);
    assert_eq!(room.line().len(), 1);
    let retry = Request::RetryTurn {
        thread_id: room.id.clone(),
        turn_id: failed.id,
    };
    room.ask(retry).await;
    room.done(3).await;
    assert_eq!(room.line(), []);
    assert!(room.heard().contains("pull"));
}

#[tokio::test]
async fn a_yes_while_the_thread_is_put_away_is_none() {
    let room = Room::new().await;
    room.at_work("held:push").await;
    let held = room.open().remove(0);
    let put_away = room.core.thread_call(&room.id, |reply| ThreadCmd::Resolve {
        resolved: true,
        stop: true,
        by_agent: false,
        step: None,
        reply,
    });
    let (put_away, is_taken) =
        tokio::join!(put_away, room.answer(&held.id, DecisionKind::AllowOnce));
    put_away.unwrap();
    assert!(is_taken, "the turn was over too soon to tell");
    room.done(1).await;
    room.heard_nothing().await;
}

/// The card came after they had written: they haven't seen it yet.
#[tokio::test]
async fn a_message_written_before_leaves_the_card() {
    let room = Room::new().await;
    let slow = Request::SendMessage {
        thread_id: room.id.clone(),
        text: "slow one two three".into(),
        attachments: vec![],
    };
    room.ask(slow).await;
    for text in ["held:push", "and then"] {
        let next = Request::Enqueue {
            thread_id: room.id.clone(),
            text: text.into(),
            attachments: vec![],
            answers: None,
            reply: None,
        };
        room.ask(next).await;
    }
    room.done(3).await;
    assert_eq!(room.open().len(), 1);
}

/// The card waits for a press: it neither takes what is typed, nor keeps it
/// from the question that the agent waits with.
#[tokio::test]
async fn what_is_typed_answers_the_question_and_never_the_card() {
    let room = Room::new().await;
    let typed = |text: &str, answers: Option<&RequestId>| Request::Enqueue {
        thread_id: room.id.clone(),
        text: text.into(),
        attachments: vec![],
        answers: answers.cloned(),
        reply: None,
    };
    room.ask(typed("held:push one question", None)).await;
    wait_for(&room.core, &room.id, |_, _| room.open().len() == 2).await;
    let (held, question): (Vec<_>, Vec<_>) = room.open().into_iter().partition(|r| r.is_held());
    let (held, question) = (&held[0].id, &question[0].id);
    room.ask(typed("Neither", Some(question))).await;
    room.done(1).await;
    let open = room.open();
    assert!(open.len() == 1 && open[0].is_held(), "{open:?}");
    let all = room.requests();
    let asked = all.iter().find(|r| !r.is_held()).expect("the question");
    let reply = asked.reply.as_ref().expect("an answer");
    assert_eq!(reply.answers[0].answers, ["Neither"]);

    room.ask(typed("Allow Once", Some(held))).await;
    room.done(2).await;
    assert_eq!(room.heard(), "", "nothing was allowed");
    assert_eq!(room.open(), []);
}

#[tokio::test]
async fn a_yes_in_an_archived_project_puts_no_agent_to_work() {
    let room = Room::new().await;
    room.at_work("held:push").await;
    room.done(1).await;
    let held = room.open().remove(0);
    let project_id = thread_snapshot(&room.core, &room.id).0.project_id;
    let archive = |archived| Request::ArchiveProject {
        project_id: project_id.clone(),
        archived,
    };
    room.ask(archive(true)).await;
    assert!(room.answer(&held.id, DecisionKind::AllowOnce).await);
    assert_eq!(thread_snapshot(&room.core, &room.id).1.len(), 1);
    assert_eq!(room.line().len(), 1, "it waits there");
    room.ask(archive(false)).await;
    // It goes with what they write next.
    let next = Request::SendMessage {
        thread_id: room.id.clone(),
        text: "and now".into(),
        attachments: vec![],
    };
    room.ask(next).await;
    room.done(3).await;
    assert_eq!(room.line(), []);
    assert!(room.heard().contains("push"));
}
