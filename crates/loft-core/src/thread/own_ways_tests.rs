// Changed for Aere Agents: new here.
//! `own_ways`, with agents the test plays itself.

use crate::tests::{thread_snapshot, wait_for};
use crate::{Core, CoreOptions};
use loft_harness::{
    Brought, Capabilities, Harness, HarnessEvent, SessionCommand, SessionConfig, SessionEnds,
    SessionHandle,
};
use loft_protocol::*;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;

/// A project with this file is asked about.
const ASKS: &str = "asks";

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

    fn project_files(&self, cwd: &Path, _: &HashMap<String, String>) -> Vec<Brought> {
        let asks = cwd.join(ASKS).exists();
        let one = || Brought {
            file: ASKS.into(),
            name: String::new(),
            what: "a hook".into(),
            whole: Some("a hook".into()),
            is_cut: false,
        };
        asks.then(one).into_iter().collect()
    }

    fn answers(&self, native_id: &str, given: &[(usize, String, String)]) -> Option<String> {
        (self.0 == "codex").then(|| format!("{native_id}: {given:?}"))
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
    /// The next one's, when another starts.
    others: mpsc::UnboundedReceiver<SessionEnds>,
    dir: tempfile::TempDir,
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
            others: sessions,
            core,
            id,
            dir,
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

    /// Once the engine has heard all that the agent did so far.
    async fn is_heard(&self, mark: &str) {
        self.warns(mark);
        wait_for(&self.core, &self.id, |_, _| {
            self.shown().iter().any(|shown| shown == mark)
        })
        .await;
    }

    fn answers(&self, tool: &str) {
        self.agent.emit(HarnessEvent::ItemCompleted {
            native_id: tool.into(),
            body: None,
            tool_result: Some(loft_harness::ToolResult {
                output: "a file".into(),
                is_error: false,
                images: vec![],
            }),
            status: ItemStatus::Completed,
        });
    }

    fn warns(&self, text: &str) {
        self.agent.emit(HarnessEvent::Notice {
            level: NoticeLevel::Warning,
            text: text.into(),
        });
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
            reply: None,
        };
        self.ask(request).await.unwrap();
    }

    async fn queue(&self, text: &str) {
        let request = Request::Enqueue {
            thread_id: self.id.clone(),
            text: text.into(),
            attachments: vec![],
            answers: None,
            reply: None,
        };
        self.ask(request).await.unwrap();
    }

    async fn told_by_an_agent(&self, text: &str) {
        let message = crate::thread::Outgoing {
            text: text.into(),
            from: Some(MessageFrom::Coordinator),
            most: Some(Writer {
                agent: self.thread().harness,
                mode: self.thread().permission_mode,
                mode_id: None,
            }),
            ..Default::default()
        };
        let queue = crate::Way::Queue;
        self.core.send_in(&self.id, message, queue).await.unwrap();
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

    fn thread(&self) -> Thread {
        match self.core.snapshot(&Topic::Thread(self.id.clone())).unwrap() {
            Snapshot::Thread { thread, .. } => thread,
            _ => panic!(),
        }
    }

    /// What the conversation shows of messages and notices.
    fn shown(&self) -> Vec<String> {
        let items = thread_snapshot(&self.core, &self.id).2;
        let words = items.into_iter().filter_map(|item| match item.body {
            ItemBody::UserMessage { text, .. } | ItemBody::Notice { text, .. } => Some(text),
            _ => None,
        });
        words.collect()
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

/// What a stop does to a message the agent had in its turn.
#[tokio::test]
async fn what_the_agent_had_not_read_is_in_line_again() {
    // The one that was read is not.
    for agent in ["opencode", "copilot", "antigravity"] {
        let mut chat = Chat::with(agent).await;
        chat.runs("t1");
        chat.steer("one").await;
        chat.is_steered("one").await;
        chat.answers("t1");
        chat.runs("t2");
        chat.is_heard("the first two").await;
        chat.steer("two").await;
        chat.is_steered("two").await;
        chat.answers("t2");
        chat.is_heard("the second's end").await;
        chat.queue("three").await;
        chat.stop().await;
        chat.warns("Not sent: two");
        chat.warns("Something else");
        chat.is_stopped().await;
        let together = if agent == "antigravity" {
            "two\n\nthree"
        } else {
            "two"
        };
        chat.begins(together).await;
        chat.is_over(0).await;
        assert_eq!(
            chat.shown(),
            [
                "go",
                "one",
                "the first two",
                "the second's end",
                "Something else",
                together
            ],
            "{agent}"
        );
    }
}

#[tokio::test]
async fn codex_says_what_it_read() {
    let mut chat = Chat::with("codex").await;
    for text in ["one", "two", "three"] {
        chat.steer(text).await;
        chat.is_steered(text).await;
    }
    chat.queue("later").await;
    chat.agent.emit(HarnessEvent::Read("two".into()));
    chat.is_heard("what it read").await;
    chat.stop().await;
    chat.is_stopped().await;
    chat.is_over(0).await;
    // It waits, for the person to have it back.
    assert_eq!(chat.waiting(), ["three", "later"]);
    assert_eq!(chat.shown(), ["go", "one", "two", "what it read"]);
    assert_eq!(chat.turns(), 1);
}

impl Chat {
    /// The agent asks these questions in message `id`, and goes on.
    async fn asks_in_passing(&self, id: &str, questions: &[&str]) -> RuntimeRequest {
        let body = |text: &str| ItemBody::AssistantMessage { text: text.into() };
        self.agent.emit(HarnessEvent::ItemStarted {
            native_id: id.into(),
            body: body(""),
            parent: None,
        });
        self.agent.emit(HarnessEvent::ItemCompleted {
            native_id: id.into(),
            body: Some(body(&questions.join(" "))),
            tool_result: None,
            status: ItemStatus::Completed,
        });
        let question = |(at, question): (usize, &&str)| Question {
            id: at.to_string(),
            header: String::new(),
            question: (*question).into(),
            options: Vec::new(),
            multi_select: false,
            allow_other: true,
            secret: false,
        };
        self.agent.emit(HarnessEvent::Asked {
            native_id: id.into(),
            questions: questions.iter().enumerate().map(question).collect(),
        });
        self.is_heard(&format!("what it asks in {id}")).await;
        let mut requests = thread_snapshot(&self.core, &self.id).3;
        requests.retain(|r| r.status == RequestStatus::Open);
        assert_eq!(requests.len(), 1);
        requests.remove(0)
    }

    async fn answers_card(&self, request: &RuntimeRequest, answers: [&str; 2]) {
        let answers = answers.iter().enumerate();
        let answers = answers.filter(|(_, words)| !words.is_empty());
        let answers = answers.map(|(at, words)| QuestionAnswer {
            id: at.to_string(),
            answers: vec![(*words).into()],
        });
        let reply = RequestReply {
            answers: answers.collect(),
            message: None,
        };
        let answer = Request::RespondRequest {
            thread_id: self.id.clone(),
            request_id: request.id.clone(),
            decision: DecisionKind::AllowOnce,
            reply: Some(reply),
        };
        self.ask(answer).await.unwrap();
    }

    fn open(&self) -> usize {
        let requests = thread_snapshot(&self.core, &self.id).3;
        let open = requests.iter().filter(|r| r.status == RequestStatus::Open);
        open.count()
    }
}

const BOTH: &[&str] = &["Red or blue?", "When?"];

#[tokio::test]
async fn what_an_agent_asks_in_passing_is_answered_into_its_turn() {
    let mut chat = Chat::with("codex").await;
    let asked = chat.asks_in_passing("call_1", BOTH).await;
    assert!(asked.is_ask_person() && asked.item_id.is_some());
    // It works on meanwhile.
    assert_eq!(chat.thread().status, ThreadStatus::Running);
    chat.answers_card(&asked, ["Blue", "At 5"]).await;
    chat.is_steered(r#"call_1: [(0, "Red or blue?", "Blue"), (1, "When?", "At 5")]"#)
        .await;
    assert_eq!((chat.open(), chat.line().len()), (0, 0));
    let shown = "Re: Red or blue?\nBlue\n\nRe: When?\nAt 5";
    assert_eq!(chat.shown().last().unwrap(), shown);
    assert_eq!(chat.turns(), 1);
}

#[tokio::test]
async fn what_an_agent_asks_in_passing_waits_past_its_turn() {
    let mut chat = Chat::with("codex").await;
    let asked = chat.asks_in_passing("call_1", BOTH).await;
    chat.ends(TurnStatus::Completed);
    chat.is_over(0).await;
    assert_eq!(chat.open(), 1);
    // One of them is skipped.
    chat.answers_card(&asked, ["", "At 5"]).await;
    chat.begins(r#"call_1: [(1, "When?", "At 5")]"#).await;
    // Both are: nobody has to hear of that.
    let asked = chat.asks_in_passing("call_2", BOTH).await;
    chat.answers_card(&asked, ["", ""]).await;
    assert_eq!((chat.open(), chat.line().len()), (0, 0));
    chat.ends(TurnStatus::Completed);
    chat.is_over(1).await;
    assert_eq!(chat.turns(), 2);
}

#[tokio::test]
async fn what_the_person_writes_answers_what_was_asked_in_passing() {
    let mut chat = Chat::with("codex").await;
    let asked = chat.asks_in_passing("call_1", &["Red or blue?"]).await;
    let typed = Request::Enqueue {
        thread_id: chat.id.clone(),
        text: "Whatever you like".into(),
        attachments: vec![],
        answers: Some(asked.id),
        reply: None,
    };
    chat.ask(typed).await.unwrap();
    chat.is_steered(r#"call_1: [(0, "Red or blue?", "Whatever you like")]"#)
        .await;
    assert_eq!(chat.open(), 0);
}

/// An agent without a form of its own for it reads the answer in Aere's words.
#[tokio::test]
async fn another_agent_is_told_in_words() {
    let mut chat = Chat::with("claude").await;
    let asked = chat.asks_in_passing("m", BOTH).await;
    chat.ends(TurnStatus::Completed);
    chat.is_over(0).await;
    chat.answers_card(&asked, ["Red", ""]).await;
    match chat.told().await {
        SessionCommand::StartTurn(input) => {
            assert!(
                input.text.contains("Re: Red or blue?\nRed"),
                "{}",
                input.text
            );
        }
        other => panic!("{other:?}"),
    }
}

/// Nor does one that the chat was given to since read the other's form.
#[tokio::test]
async fn an_answer_has_the_form_of_the_agent_that_asked() {
    use loft_protocol::SaidToAgent;
    let chat = Chat::with("codex").await;
    let said = SaidToAgent {
        agent: HarnessId(HarnessId::CODEX.into()),
        text: "<form>".into(),
    };
    let from = MessageFrom::Answer {
        said: Some(said),
        is_with_question: true,
    };
    let told = |agent: &str| {
        let agent = HarnessId(agent.into());
        chat.core.delivered(&agent, Some(&from), "Re: When?\nNow")
    };
    assert_eq!(told(HarnessId::CODEX), "<form>");
    assert!(told(HarnessId::CLAUDE).contains("Re: When?\nNow"));
}

/// A yes is taken back by a stop: the words that told of it don't wait to say it later.
#[tokio::test]
async fn a_yes_the_agent_had_not_read_is_not_in_line_again() {
    let mut chat = Chat::with("codex").await;
    chat.agent.emit(HarnessEvent::HeldBack {
        kind: RequestKind::ToolApproval,
        title: "Shell: push".into(),
        detail: serde_json::json!({ "tool": "Shell" }),
        approval: serde_json::json!({ "command": "push" }),
    });
    chat.is_heard("what was held back").await;
    let held = thread_snapshot(&chat.core, &chat.id).3.remove(0);
    let yes = Request::RespondRequest {
        thread_id: chat.id.clone(),
        request_id: held.id,
        decision: DecisionKind::AllowOnce,
        reply: None,
    };
    chat.ask(yes).await.unwrap();
    let now = Request::SendQueued {
        thread_id: chat.id.clone(),
        id: chat.line()[0].id,
    };
    chat.ask(now).await.unwrap();
    chat.is_steered(super::held::GO_AHEAD).await;
    chat.stop().await;
    chat.is_stopped().await;
    chat.is_over(0).await;
    assert!(chat.line().is_empty(), "{:?}", chat.line());
    assert_eq!(chat.turns(), 1);
}

#[tokio::test]
async fn a_turn_that_ends_by_itself_has_read_everything_and_a_failed_one_has_not() {
    for (status, waits) in [
        (TurnStatus::Completed, &[][..]),
        (TurnStatus::Failed, &["one"][..]),
    ] {
        let mut chat = Chat::with("codex").await;
        chat.steer("one").await;
        chat.is_steered("one").await;
        chat.ends(status);
        chat.is_over(0).await;
        assert_eq!(chat.waiting(), waits, "{status:?}");
        assert_eq!(chat.turns(), 1);
    }
}

#[tokio::test]
async fn claude_goes_on_with_it_by_itself_while_it_runs() {
    let mut chat = Chat::with("claude").await;
    chat.runs("t1");
    chat.steer("one").await;
    chat.is_steered("one").await;
    chat.stop().await;
    chat.is_stopped().await;
    chat.is_over(0).await;
    assert_eq!(chat.waiting(), [""; 0]);
    assert_eq!(chat.shown(), ["go", "one"]);

    let mut chat = Chat::with("claude").await;
    chat.runs("t1");
    chat.steer("one").await;
    chat.is_steered("one").await;
    chat.agent.emit(HarnessEvent::Exited {
        code: Some(1),
        stderr_tail: String::new(),
    });
    chat.is_over(0).await;
    assert_eq!(chat.waiting(), ["one"]);
}

#[tokio::test]
async fn what_is_written_after_stop_is_for_the_next_turn() {
    for agent in ["codex", "opencode"] {
        let mut chat = Chat::with(agent).await;
        chat.stop().await;
        chat.steer("one").await;
        assert_eq!(chat.waiting(), ["one"], "{agent}");
        chat.is_stopped().await;
        chat.begins("one").await;
        // That turn takes messages again.
        chat.steer("two").await;
        chat.is_steered("two").await;
    }
}

#[tokio::test]
async fn nothing_is_stopped_for_nothing() {
    let mut chat = Chat::with("claude").await;
    chat.send_now(None).await.unwrap();
    chat.runs("t1");
    chat.steer("one").await;
    chat.is_steered("one").await;
    assert_eq!(chat.turns(), 1);
}

/// What an agent wrote never goes before the person's own words, which they stopped the turn for.
#[tokio::test]
async fn the_persons_message_goes_before_an_agents() {
    for now in [false, true] {
        let mut chat = Chat::with("opencode").await;
        chat.told_by_an_agent("from an agent").await;
        chat.queue("mine").await;
        if now {
            chat.send_now(None).await.unwrap();
        } else {
            chat.stop().await;
        }
        chat.is_stopped().await;
        chat.begins("mine").await;
        assert_eq!(chat.waiting(), ["from an agent"]);
    }
    // Alone it waits for the person after a stop.
    let mut chat = Chat::with("opencode").await;
    chat.told_by_an_agent("from an agent").await;
    chat.stop().await;
    chat.is_stopped().await;
    chat.is_over(0).await;
    assert_eq!(chat.waiting(), ["from an agent"]);
}

#[tokio::test]
async fn a_turns_messages_are_not_for_a_later_ones_tools() {
    let mut chat = Chat::with("claude").await;
    chat.steer("one").await;
    chat.ends(TurnStatus::Failed);
    chat.is_over(0).await;
    chat.queue("go on").await;
    let last = chat.line()[1].id;
    // The first is what it would run by itself.
    let thread_id = chat.id.clone();
    chat.ask(Request::SendQueued {
        thread_id,
        id: last,
    })
    .await
    .unwrap();
    chat.begins("go on").await;
    chat.runs("t1");
    chat.steer("two").await;
    chat.is_steered("two").await;
    assert_eq!(chat.waiting(), ["one"]);
}

#[tokio::test]
async fn a_message_that_has_not_gone_out_is_not_stopped_for_the_next() {
    let mut chat = Chat::with("claude").await;
    chat.ends(TurnStatus::Completed);
    chat.is_over(0).await;
    chat.agent.emit(HarnessEvent::Exited {
        code: Some(0),
        stderr_tail: String::new(),
    });
    while chat.agent.commands.recv().await.is_some() {}
    // The agent starts again only once the person has said yes to the project's files.
    std::fs::write(chat.dir.path().join(ASKS), "").unwrap();
    for text in ["next", "later"] {
        chat.queue(text).await;
    }
    wait_for(&chat.core, &chat.id, |_, _| {
        !thread_snapshot(&chat.core, &chat.id).3.is_empty()
    })
    .await;
    chat.send_now(None).await.unwrap();
    let turns = thread_snapshot(&chat.core, &chat.id).1;
    assert_eq!(turns.len(), 2);
    assert_eq!(turns.last().unwrap().status, TurnStatus::Running);
    assert_eq!(chat.shown().last().unwrap(), "next");
    assert_eq!(chat.waiting(), ["later"]);
}

/// The person may send what waits because the chat may do more than the agent that wrote it. Until it goes, it stays held.
#[tokio::test]
async fn a_held_message_that_did_not_go_is_held_again() {
    let mut chat = Chat::with("opencode").await;
    let more = Request::SetPermissionMode {
        thread_id: chat.id.clone(),
        mode: Some(PermissionMode::FullAccess),
        id: None,
        agent: None,
    };
    chat.told_by_an_agent("held").await;
    chat.ask(more).await.unwrap();
    let held = &chat.line()[0];
    assert!(held.is_held);
    let id = held.id;
    chat.send_now(Some(id)).await.unwrap();
    loop {
        if matches!(chat.told().await, SessionCommand::Interrupt) {
            break;
        }
    }
    chat.ends(TurnStatus::Failed);
    chat.is_over(0).await;
    assert!(chat.line()[0].is_held);
    chat.send_now(Some(id)).await.unwrap();
    wait_for(&chat.core, &chat.id, |_, turns| turns.len() == 2).await;
    assert_eq!(chat.waiting(), [""; 0]);
}

/// One message carries ten files.
#[tokio::test]
async fn messages_with_too_many_files_do_not_go_as_one() {
    let mut chat = Chat::with("claude").await;
    for (text, files) in [("one", 6), ("two", 4), ("three", 1)] {
        let file = |n| Attachment {
            name: format!("{n}.txt"),
            mime: "text/plain".into(),
            data: b"words".to_vec().into(),
            path: None,
        };
        let request = Request::Enqueue {
            thread_id: chat.id.clone(),
            text: text.into(),
            attachments: (0..files).map(file).collect(),
            answers: None,
            reply: None,
        };
        chat.ask(request).await.unwrap();
    }
    chat.ends(TurnStatus::Completed);
    match chat.told().await {
        SessionCommand::StartTurn(input) => {
            assert!(input.text.starts_with("one\n\ntwo"), "{}", input.text);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(chat.waiting(), ["three"]);
}

/// What its agent started stops with the turn that is stopped, and only with that.
#[tokio::test]
async fn its_threads_stop_only_when_it_does() {
    let mut chat = Chat::with("opencode").await;
    let spawn = Request::SpawnThread {
        from: chat.id.clone(),
        prompt: "look".into(),
        title: None,
        harness: None,
        model: None,
        effort: None,
        permission_mode: None,
        worktree: false,
        top_level: false,
        chat: false,
    };
    chat.ask(spawn).await.unwrap();
    let next = tokio::time::timeout(Duration::from_secs(60), chat.others.recv());
    let mut child = next.await.expect("no agent was started").unwrap();
    let mut stops = async || loop {
        let next = tokio::time::timeout(Duration::from_secs(60), child.commands.recv());
        match next.await.expect("it is told nothing") {
            Some(SessionCommand::Interrupt) => return true,
            Some(SessionCommand::StartTurn(_) | SessionCommand::Steer(_)) => return false,
            Some(_) => {}
            None => panic!("it is gone"),
        }
    };
    assert!(!stops().await, "it begins");
    // Nothing waits.
    chat.send_now(None).await.unwrap();
    let last = chat.core.snapshot(&Topic::Workspace).unwrap();
    let Snapshot::Workspace { threads, .. } = last else {
        panic!()
    };
    let id = threads
        .iter()
        .find(|t| t.parent.is_some())
        .unwrap()
        .id
        .clone();
    let mark = Request::Steer {
        thread_id: id,
        text: "go on".into(),
        attachments: vec![],
        reply: None,
    };
    chat.ask(mark).await.unwrap();
    assert!(!stops().await);
    chat.queue("one").await;
    chat.send_now(None).await.unwrap();
    chat.is_stopped().await;
    assert!(stops().await);
}

/// What the person added while the agent looked for its chat goes to the new
/// session with the message, once.
#[tokio::test]
async fn what_was_added_goes_along_when_a_chat_is_lost() {
    let mut chat = Chat::with("codex").await;
    chat.steer("In red").await;
    chat.is_steered("In red").await;
    chat.agent
        .emit(loft_harness::lost_chat("no rollout found for thread id 1"));
    let next = tokio::time::timeout(Duration::from_secs(60), chat.others.recv());
    chat.agent = next.await.expect("no agent was started").unwrap();
    chat.begins("go\n\nIn red").await;
    chat.ends(TurnStatus::Completed);
    let is_done = |_: &Thread, turns: &[Turn]| turns[0].status == TurnStatus::Completed;
    wait_for(&chat.core, &chat.id, is_done).await;
    assert_eq!(thread_snapshot(&chat.core, &chat.id).1.len(), 1);
}
