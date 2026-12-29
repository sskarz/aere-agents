// Changed for Aere Agents: new here.
//! `own_ways`, with agents the test plays itself.

use crate::tests::{thread_snapshot, wait_for};
use crate::{Core, CoreOptions};
use loft_harness::{
    Capabilities, Harness, HarnessEvent, SessionCommand, SessionConfig, SessionEnds, SessionHandle,
};
use loft_protocol::*;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;

struct Played(&'static str, mpsc::UnboundedSender<SessionEnds>);

impl Harness for Played {
    fn id(&self) -> HarnessId {
        HarnessId(self.0.into())
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            steer: true,
            ..Default::default()
        }
    }

    fn open_session(&self, _: SessionConfig) -> anyhow::Result<SessionHandle> {
        let (handle, ends) = SessionHandle::pair();
        let _ = self.1.send(ends);
        Ok(handle)
    }
}

/// A chat with the agent `id`, which works on "go".
struct Chat {
    core: Arc<Core>,
    id: ThreadId,
    agent: SessionEnds,
    _dir: tempfile::TempDir,
}

impl Chat {
    async fn with(agent: &'static str) -> Chat {
        let dir = tempfile::tempdir().unwrap();
        let (tx, mut sessions) = mpsc::unbounded_channel();
        let core = Core::new(
            loft_store::Store::open(&dir.path().join("db.sqlite")).unwrap(),
            vec![Arc::new(Played(agent, tx))],
            CoreOptions {
                flush_interval: Duration::from_millis(5),
                secrets_dir: dir.path().join("secrets"),
                ..Default::default()
            },
        );
        let path = dir.path().to_string_lossy().into_owned();
        let project = match core.handle(Request::AddProject { path, name: None }).await {
            Ok(Response::Project { project }) => project.id,
            other => panic!("{other:?}"),
        };
        let thread = Request::CreateThread {
            project_id: project,
            harness: HarnessId(agent.into()),
            title: None,
        };
        let id = match core.handle(thread).await {
            Ok(Response::Thread { thread }) => thread.id,
            other => panic!("{other:?}"),
        };
        let go = Request::SendMessage {
            thread_id: id.clone(),
            text: "go".into(),
            attachments: vec![],
        };
        core.handle(go).await.unwrap();
        let session = tokio::time::timeout(Duration::from_secs(60), sessions.recv());
        let mut chat = Chat {
            agent: session.await.expect("no agent was started").unwrap(),
            core,
            id,
            _dir: dir,
        };
        chat.agent.emit(HarnessEvent::SessionReady {
            native_session_id: "s".into(),
            model: None,
            slash_commands: vec![],
            models: vec![],
        });
        chat.begins("go").await;
        chat
    }

    /// The next thing the agent is told. Questions about its plan aside.
    async fn told(&mut self) -> SessionCommand {
        loop {
            let next = tokio::time::timeout(Duration::from_secs(60), self.agent.commands.recv());
            let next = next.await.expect("the agent is told nothing").unwrap();
            if !matches!(next, SessionCommand::Limits { .. }) {
                return next;
            }
        }
    }

    /// A turn begins with this message.
    async fn begins(&mut self, with: &str) {
        match self.told().await {
            SessionCommand::StartTurn(input) => assert_eq!(input.text, with),
            other => panic!("{other:?}"),
        }
        self.agent.emit(HarnessEvent::TurnStarted);
    }

    async fn is_steered(&mut self, with: &str) {
        match self.told().await {
            SessionCommand::Steer(input) => assert_eq!(input.text, with),
            other => panic!("{other:?}"),
        }
    }

    async fn is_stopped(&mut self) {
        let told = self.told().await;
        assert!(matches!(told, SessionCommand::Interrupt), "{told:?}");
        self.ends(TurnStatus::Interrupted);
    }

    fn ends(&self, status: TurnStatus) {
        self.agent.emit(HarnessEvent::TurnCompleted {
            status,
            usage: None,
            error: None,
        });
    }

    fn runs(&self, tool: &str) {
        self.agent.emit(HarnessEvent::ItemStarted {
            native_id: tool.into(),
            body: ItemBody::ToolCall {
                tool: "Bash".into(),
                tool_kind: ToolKind::Command,
                title: "ls".into(),
                input: serde_json::json!({ "command": "ls" }),
                output: None,
                is_error: false,
                images: vec![],
            },
            parent: None,
        });
    }

    async fn ask(&self, request: Request) -> Result<Response, ErrorBody> {
        self.core.handle(request).await
    }

    async fn steer(&self, text: &str) {
        let request = Request::Steer {
            thread_id: self.id.clone(),
            text: text.into(),
            attachments: vec![],
        };
        self.ask(request).await.unwrap();
    }

    async fn queue(&self, text: &str) {
        let request = Request::Enqueue {
            thread_id: self.id.clone(),
            text: text.into(),
            attachments: vec![],
            answers: None,
        };
        self.ask(request).await.unwrap();
    }

    async fn stop(&self) {
        let thread_id = self.id.clone();
        self.ask(Request::Interrupt { thread_id }).await.unwrap();
    }

    async fn send_now(&self, first: Option<u64>) -> Result<Response, ErrorBody> {
        let thread_id = self.id.clone();
        self.ask(Request::SendQueueNow { thread_id, first }).await
    }

    fn line(&self) -> Vec<QueuedMessage> {
        match self.core.snapshot(&Topic::Thread(self.id.clone())).unwrap() {
            Snapshot::Thread { queue, .. } => queue,
            _ => panic!(),
        }
    }

    fn waiting(&self) -> Vec<String> {
        self.line().into_iter().map(|m| m.text).collect()
    }

    /// Once the engine has written down that the `nth` turn ended.
    async fn is_over(&self, nth: usize) {
        wait_for(&self.core, &self.id, |_, turns| {
            turns.get(nth).is_some_and(|t| t.status.is_terminal())
        })
        .await;
    }

    fn turns(&self) -> usize {
        thread_snapshot(&self.core, &self.id).1.len()
    }
}

#[tokio::test]
async fn claude_reads_a_message_once_it_runs_a_tool() {
    let mut chat = Chat::with("claude").await;
    chat.steer("one").await;
    chat.steer("two").await;
    assert_eq!(chat.waiting(), ["one", "two"]);
    // Until then it can be taken back.
    let id = chat.line()[0].id;
    let thread_id = chat.id.clone();
    chat.ask(Request::Dequeue { thread_id, id }).await.unwrap();
    chat.runs("t1");
    chat.is_steered("two").await;
    assert_eq!(chat.waiting(), [""; 0]);
    // It runs one: this goes in at once.
    chat.steer("three").await;
    chat.is_steered("three").await;
    assert_eq!(chat.turns(), 1);
}

#[tokio::test]
async fn a_message_that_went_cannot_be_taken_back() {
    let mut chat = Chat::with("claude").await;
    chat.steer("one").await;
    let id = chat.line()[0].id;
    chat.runs("t1");
    chat.is_steered("one").await;
    let thread_id = chat.id.clone();
    let answer = chat.ask(Request::Dequeue { thread_id, id }).await;
    assert_eq!(answer.unwrap_err().code, ErrorCode::NotFound);
}

#[tokio::test]
async fn what_claude_did_not_read_in_the_turn_is_the_next_message() {
    let mut chat = Chat::with("claude").await;
    chat.steer("one").await;
    chat.queue("two").await;
    chat.ends(TurnStatus::Completed);
    chat.begins("one\n\ntwo").await;
    assert_eq!(chat.waiting(), [""; 0]);
    // The next turn's tools have nothing to do with it.
    chat.steer("three").await;
    chat.runs("t1");
    chat.is_steered("three").await;
}

#[tokio::test]
async fn the_others_are_steered_at_once() {
    let mut chat = Chat::with("codex").await;
    chat.steer("one").await;
    chat.is_steered("one").await;
}

#[tokio::test]
async fn after_a_stop_the_queue_goes_at_once() {
    for (agent, next) in [
        ("claude", "one\n\ntwo"),
        ("antigravity", "one\n\ntwo"),
        ("opencode", "one"),
        ("copilot", "one"),
    ] {
        let mut chat = Chat::with(agent).await;
        chat.queue("one").await;
        chat.queue("two").await;
        chat.stop().await;
        chat.is_stopped().await;
        chat.begins(next).await;
    }
}

#[tokio::test]
async fn codex_and_unknown_agents_keep_theirs_after_a_stop() {
    for agent in ["codex", "fake"] {
        let mut chat = Chat::with(agent).await;
        chat.queue("one").await;
        chat.queue("two").await;
        chat.stop().await;
        chat.is_stopped().await;
        chat.is_over(0).await;
        // Taken after the turn's end: nothing was sent in between.
        assert_eq!(chat.waiting(), ["one", "two"], "{agent}");
        // Unless they are to go now.
        chat.send_now(None).await.unwrap();
        chat.begins("one").await;
        let second = chat.line()[0].id;
        chat.queue("three").await;
        let third = chat.line()[1].id;
        chat.send_now(Some(third)).await.unwrap();
        chat.is_stopped().await;
        chat.begins("three").await;
        assert_eq!(chat.line()[0].id, second);
        assert_eq!(chat.turns(), 3);
        // Said once, it doesn't count for the next stop.
        chat.stop().await;
        chat.is_stopped().await;
        chat.is_over(2).await;
        assert_eq!(chat.waiting(), ["two"], "{agent}");
    }
}

#[tokio::test]
async fn a_failed_turn_holds_the_queue_whoever_works() {
    let mut chat = Chat::with("claude").await;
    chat.steer("one").await;
    chat.ends(TurnStatus::Failed);
    chat.is_over(0).await;
    assert_eq!(chat.waiting(), ["one"]);
    // The person's next message goes behind it.
    chat.queue("two").await;
    chat.send_now(None).await.unwrap();
    chat.begins("one\n\ntwo").await;
}

#[tokio::test]
async fn a_command_goes_alone() {
    let mut chat = Chat::with("claude").await;
    for text in ["one", "/compact", "two", "three"] {
        chat.queue(text).await;
    }
    for next in ["one", "/compact", "two\n\nthree"] {
        chat.ends(TurnStatus::Completed);
        chat.begins(next).await;
    }
}

#[tokio::test]
async fn a_message_that_is_gone_is_not_sent() {
    let chat = Chat::with("claude").await;
    chat.queue("one").await;
    let gone = chat.send_now(Some(999)).await.unwrap_err();
    assert_eq!(gone.code, ErrorCode::NotFound);
    assert_eq!(chat.waiting(), ["one"]);
    assert_eq!(chat.turns(), 1);
}
