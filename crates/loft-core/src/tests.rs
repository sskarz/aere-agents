// Changed for Aere Agents.
mod lost_chats;
mod takes_over;

use super::*;
use loft_config::Paths;
use loft_harness::fake::FakeHarness;
use loft_protocol::waits;
use loft_protocol::{
    DecisionKind, ItemBody, MessageFrom, PermissionMode, QueuedMessage, RequestStatus, Snapshot,
    ThreadWorkspace,
};
use std::time::Duration;

/// A home folder of Aere's in `dir`, for settings to be written in.
fn scratch_paths(dir: &std::path::Path) -> Paths {
    let paths = Paths::new(dir);
    std::fs::create_dir_all(paths.private_dir()).unwrap();
    paths
}

pub(crate) struct Fixture {
    pub(crate) core: Arc<Core>,
    _dir: tempfile::TempDir,
    db: PathBuf,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("db.sqlite");
    let core = Core::new(
        Store::open(&db).unwrap(),
        vec![Arc::new(FakeHarness)],
        CoreOptions {
            flush_interval: Duration::from_millis(20),
            secrets_dir: dir.path().join("secrets"),
            ..Default::default()
        },
    );
    Fixture {
        core,
        _dir: dir,
        db,
    }
}

pub(crate) async fn new_thread(core: &Arc<Core>, dir: &std::path::Path) -> Thread {
    let Response::Project { project } = core
        .handle(Request::AddProject {
            path: dir.to_string_lossy().into_owned(),
            name: None,
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    let Response::Thread { thread } = core
        .handle(Request::CreateThread {
            project_id: project.id,
            harness: HarnessId(HarnessId::FAKE.into()),
            title: None,
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    thread
}

pub(crate) fn thread_snapshot(
    core: &Core,
    id: &ThreadId,
) -> (
    Thread,
    Vec<loft_protocol::Turn>,
    Vec<Item>,
    Vec<loft_protocol::RuntimeRequest>,
) {
    match core.snapshot(&Topic::Thread(id.clone())).unwrap() {
        Snapshot::Thread {
            thread,
            turns,
            items,
            requests,
            ..
        } => (thread, turns, items, requests),
        _ => panic!(),
    }
}

pub(crate) async fn wait_for(
    core: &Core,
    id: &ThreadId,
    pred: impl Fn(&Thread, &[loft_protocol::Turn]) -> bool,
) {
    // Only something that never comes takes that long. By the clock: a look at
    // a thread that grows and grows is slow by itself.
    let end = std::time::Instant::now() + Duration::from_secs(60);
    while std::time::Instant::now() < end {
        let (thread, turns, _, _) = thread_snapshot(core, id);
        if pred(&thread, &turns) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("condition not reached");
}

fn turn_done(_: &Thread, turns: &[loft_protocol::Turn]) -> bool {
    turns.last().is_some_and(|t| t.status.is_terminal())
}

/// A worktree being made or removed for another thread (a cleanup removing
/// gigabytes of build output took half a minute) never holds up a message
/// to a thread that has no worktree to set up.
#[tokio::test]
async fn a_message_never_waits_on_another_threads_worktree() {
    let f = fixture();
    let thread = new_thread(&f.core, f._dir.path()).await;
    let held = f.core.worktree_lock.lock().await;
    tokio::time::timeout(
        Duration::from_secs(5),
        f.core.handle(Request::SendMessage {
            thread_id: thread.id.clone(),
            text: "hello".into(),
            attachments: vec![],
        }),
    )
    .await
    .expect("the message waited for another thread's worktree")
    .unwrap();
    wait_for(&f.core, &thread.id, turn_done).await;
    drop(held);
}

#[tokio::test]
async fn message_streams_and_completes() {
    let f = fixture();
    let thread = new_thread(&f.core, f._dir.path()).await;
    let mut bus = f.core.subscribe();

    f.core
        .handle(Request::SendMessage {
            thread_id: thread.id.clone(),
            text: "hello world".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_for(&f.core, &thread.id, turn_done).await;

    let (thread_now, turns, items, _) = thread_snapshot(&f.core, &thread.id);
    assert_eq!(thread_now.title, "hello world");
    assert_eq!(thread_now.status, ThreadStatus::Idle);
    assert!(thread_now.native_session_id.is_some());
    assert_eq!(turns[0].status, TurnStatus::Completed);
    assert!(matches!(&items[0].body, ItemBody::UserMessage { text, .. } if text == "hello world"));
    assert!(
        matches!(&items[1].body, ItemBody::AssistantMessage { text } if text == "echo: hello world"),
        "{:?}",
        items[1]
    );
    assert_eq!(items[1].status, ItemStatus::Completed);

    // Deltas were broadcast with contiguous offsets.
    let mut rebuilt = String::new();
    while let Ok(msg) = bus.try_recv() {
        if let BusMsg::Delta(d) = msg {
            assert_eq!(d.offset, rebuilt.len());
            rebuilt.push_str(&d.text);
        }
    }
    assert_eq!(rebuilt, "echo: hello world");
}

#[tokio::test]
async fn drafts_persist_until_the_first_message() {
    let f = fixture();
    let thread = new_thread(&f.core, f._dir.path()).await;
    assert!(!thread.is_started());
    f.core
        .handle(Request::SetDraft {
            thread_id: thread.id.clone(),
            text: "half a thought".into(),
        })
        .await
        .unwrap();
    let (t, _, _, _) = thread_snapshot(&f.core, &thread.id);
    assert_eq!(t.draft_text(), Some("half a thought"));
    assert_eq!(
        t.updated_at_ms, thread.updated_at_ms,
        "drafts don't re-sort"
    );

    f.core
        .handle(Request::SendMessage {
            thread_id: thread.id.clone(),
            text: "half a thought".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_for(&f.core, &thread.id, turn_done).await;
    let (t, _, _, _) = thread_snapshot(&f.core, &thread.id);
    assert!(t.is_started());
    assert_eq!(t.draft, None, "sending clears the draft");
}

/// A button sent something, or the phone, while words wait in the box.
#[tokio::test]
async fn a_draft_outlasts_a_message_that_isnt_it() {
    let f = fixture();
    let thread = new_thread(&f.core, f._dir.path()).await;
    let draft = Request::SetDraft {
        thread_id: thread.id.clone(),
        text: "half a thought".into(),
    };
    f.core.handle(draft).await.unwrap();
    enqueue(&f.core, &thread.id, "half a thoughtful status?").await;
    let kept = || thread_snapshot(&f.core, &thread.id).0;
    assert!(kept().is_started());
    assert_eq!(kept().draft_text(), Some("half a thought"));
    wait_for(&f.core, &thread.id, turn_done).await;
    enqueue(&f.core, &thread.id, "half a thought\n\nwith a long paste").await;
    assert_eq!(kept().draft, None);
}

#[tokio::test]
async fn delete_thread_erases_it() {
    let f = fixture();
    let thread = new_thread(&f.core, f._dir.path()).await;
    f.core
        .handle(Request::SendMessage {
            thread_id: thread.id.clone(),
            text: "hello".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_for(&f.core, &thread.id, turn_done).await;
    // What its tabs' tools saved.
    let captures = loft_config::private_temp_dir("aere-agents-browser").unwrap();
    let captures = captures.join(thread.id.as_str());
    std::fs::create_dir(&captures).unwrap();
    std::fs::write(captures.join("page.png"), "").unwrap();
    f.core
        .handle(Request::DeleteThread {
            thread_id: thread.id.clone(),
        })
        .await
        .unwrap();
    assert!(!captures.exists());
    let threads = f.core.with_store(|s| s.threads()).unwrap();
    assert!(threads.iter().all(|t| t.id != thread.id));
    let (turns, items) = f
        .core
        .with_store(|s| Ok((s.turns(&thread.id)?, s.items(&thread.id)?)))
        .unwrap();
    assert!(turns.is_empty() && items.is_empty());
    // Gone for clients too.
    let err = f
        .core
        .handle(Request::SendMessage {
            thread_id: thread.id.clone(),
            text: "again".into(),
            attachments: vec![],
        })
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
}

/// What a tool answered with in pictures (an image read, a screenshot) is
/// kept with the thread's attachments and named on the call, and goes when
/// the thread does.
#[tokio::test]
async fn pictures_tools_answer_with_are_kept_with_the_thread() {
    let dir = tempfile::tempdir().unwrap();
    let attachments = dir.path().join("attachments");
    let core = Core::new(
        Store::open(&dir.path().join("db.sqlite")).unwrap(),
        vec![Arc::new(FakeHarness)],
        CoreOptions {
            flush_interval: Duration::from_millis(20),
            attachments_dir: attachments.clone(),
            ..Default::default()
        },
    );
    let thread = new_thread(&core, dir.path()).await;
    core.handle(Request::SendMessage {
        thread_id: thread.id.clone(),
        text: "see:2".into(),
        attachments: vec![],
    })
    .await
    .unwrap();
    wait_for(&core, &thread.id, turn_done).await;
    let (_, _, items, _) = thread_snapshot(&core, &thread.id);
    let pictures: Vec<_> = items
        .iter()
        .filter_map(|i| match &i.body {
            ItemBody::ToolCall { images, .. } => Some(images.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(pictures.len(), 2, "{items:?}");
    for images in &pictures {
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].mime, "image/png");
        let path = std::path::Path::new(&images[0].path);
        assert!(path.starts_with(attachments.join(thread.id.as_str())));
        assert!(std::fs::read(path).unwrap().starts_with(b"\x89PNG"));
    }
    // Saved with the call, as clients will load it again.
    let stored = core.with_store(|s| s.items(&thread.id)).unwrap();
    assert!(stored.iter().any(|i| matches!(&i.body,
        ItemBody::ToolCall { images, .. } if images == &pictures[0])));

    core.handle(Request::DeleteThread {
        thread_id: thread.id.clone(),
    })
    .await
    .unwrap();
    assert!(!attachments.join(thread.id.as_str()).exists());
}

#[tokio::test]
async fn second_turn_rejected_while_running_then_interrupt() {
    let f = fixture();
    let thread = new_thread(&f.core, f._dir.path()).await;
    f.core
        .handle(Request::SendMessage {
            thread_id: thread.id.clone(),
            text: "slow one two three four five six".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    let err = f
        .core
        .handle(Request::SendMessage {
            thread_id: thread.id.clone(),
            text: "again".into(),
            attachments: vec![],
        })
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Conflict);

    tokio::time::sleep(Duration::from_millis(500)).await;
    // Mid-stream, the snapshot overlays live text.
    let (_, _, items, _) = thread_snapshot(&f.core, &thread.id);
    assert!(matches!(&items[1].body, ItemBody::AssistantMessage { text } if !text.is_empty()));

    f.core
        .handle(Request::Interrupt {
            thread_id: thread.id.clone(),
        })
        .await
        .unwrap();
    wait_for(&f.core, &thread.id, turn_done).await;
    let (_, turns, _, _) = thread_snapshot(&f.core, &thread.id);
    assert_eq!(turns[0].status, TurnStatus::Interrupted);
}

#[tokio::test]
async fn steering_goes_into_the_running_turn() {
    let f = fixture();
    let thread = new_thread(&f.core, f._dir.path()).await;
    // Idle: a steer is just a message.
    f.core
        .handle(Request::Steer {
            thread_id: thread.id.clone(),
            text: "slow one two three four five six".into(),
            attachments: vec![],
            reply: None,
        })
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    f.core
        .handle(Request::Steer {
            thread_id: thread.id.clone(),
            text: "also this".into(),
            attachments: vec![],
            reply: None,
        })
        .await
        .unwrap();
    wait_for(&f.core, &thread.id, turn_done).await;
    let (_, turns, items, _) = thread_snapshot(&f.core, &thread.id);
    // One turn, not stopped: both messages in it, and the agent heard the second.
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].status, TurnStatus::Completed);
    let users: Vec<&str> = items
        .iter()
        .filter_map(|i| match &i.body {
            ItemBody::UserMessage { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(users, ["slow one two three four five six", "also this"]);
    assert!(items.iter().any(|i| matches!(&i.body,
        ItemBody::AssistantMessage { text } if text == "heard: also this")));
    assert!(
        items
            .iter()
            .all(|i| i.turn_id.as_ref() == Some(&turns[0].id))
    );
}

#[tokio::test]
async fn approval_allow_flow() {
    let f = fixture();
    let thread = new_thread(&f.core, f._dir.path()).await;
    f.core
        .handle(Request::SendMessage {
            thread_id: thread.id.clone(),
            text: "please approve this".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_for(&f.core, &thread.id, |t, _| {
        t.status == ThreadStatus::WaitingApproval
    })
    .await;
    let (_, _, items, requests) = thread_snapshot(&f.core, &thread.id);
    let request = &requests[0];
    assert_eq!(request.status, RequestStatus::Open);
    assert!(request.item_id.is_some(), "request linked to its tool item");
    assert!(
        items
            .iter()
            .any(|i| Some(&i.id) == request.item_id.as_ref())
    );

    f.core
        .handle(Request::RespondRequest {
            thread_id: thread.id.clone(),
            request_id: request.id.clone(),
            decision: DecisionKind::AllowOnce,
            reply: None,
        })
        .await
        .unwrap();
    wait_for(&f.core, &thread.id, turn_done).await;
    let (thread_now, turns, items, requests) = thread_snapshot(&f.core, &thread.id);
    assert_eq!(turns[0].status, TurnStatus::Completed);
    assert_eq!(thread_now.status, ThreadStatus::Idle);
    assert_eq!(requests[0].status, RequestStatus::Resolved);
    assert_eq!(requests[0].decision, Some(DecisionKind::AllowOnce));
    let tool = items
        .iter()
        .find(|i| matches!(i.body, ItemBody::ToolCall { .. }))
        .unwrap();
    assert_eq!(tool.status, ItemStatus::Completed);
}

#[tokio::test]
async fn question_answers_reach_the_agent_and_stay_on_record() {
    let f = fixture();
    let thread = new_thread(&f.core, f._dir.path()).await;
    f.core
        .handle(Request::SendMessage {
            thread_id: thread.id.clone(),
            text: "a question for you".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_for(&f.core, &thread.id, |t, _| {
        t.status == ThreadStatus::WaitingApproval
    })
    .await;
    let (_, _, _, requests) = thread_snapshot(&f.core, &thread.id);
    assert_eq!(requests[0].kind, loft_protocol::RequestKind::Question);
    let questions = requests[0].questions();
    assert_eq!(questions.len(), 2);
    let reply = loft_protocol::RequestReply {
        answers: vec![loft_protocol::QuestionAnswer {
            id: questions[0].id.clone(),
            answers: vec!["SQLite".into()],
        }],
        message: None,
    };
    f.core
        .handle(Request::RespondRequest {
            thread_id: thread.id.clone(),
            request_id: requests[0].id.clone(),
            decision: DecisionKind::AllowOnce,
            reply: Some(reply.clone()),
        })
        .await
        .unwrap();
    wait_for(&f.core, &thread.id, turn_done).await;
    let (_, _, items, requests) = thread_snapshot(&f.core, &thread.id);
    assert_eq!(requests[0].reply.as_ref(), Some(&reply));
    assert!(items.iter().any(|i| matches!(&i.body,
        ItemBody::AssistantMessage { text } if text.contains("SQLite"))));
}

#[tokio::test]
async fn a_message_answers_the_question_that_is_open() {
    let f = fixture();
    for id in chats_of_every_kind(&f).await {
        answers_with_a_message(&f, &id).await;
    }
}

/// An answer is words: its files are a message beside it.
#[tokio::test]
async fn files_with_an_answer_are_not_lost() {
    let f = fixture();
    for id in chats_of_every_kind(&f).await {
        its_files_come_beside_it(&f, &id).await;
    }
}

/// A project's thread and its coordinator's chat, and a chat of no project.
async fn chats_of_every_kind(f: &Fixture) -> [ThreadId; 3] {
    let thread = new_thread(&f.core, f._dir.path()).await;
    let harness = HarnessId(HarnessId::FAKE.into());
    let mut ids = vec![thread.id];
    for ask in [
        Request::OpenCoordinator {
            project_id: thread.project_id,
            harness: harness.clone(),
        },
        Request::CreateChat {
            harness,
            folder: None,
            own_copy: false,
        },
    ] {
        let Response::Thread { thread } = f.core.handle(ask).await.unwrap() else {
            panic!()
        };
        ids.push(thread.id);
    }
    ids.try_into().unwrap()
}

fn says(id: &ThreadId, text: &str, answers: Option<&RequestId>) -> Request {
    Request::Enqueue {
        thread_id: id.clone(),
        text: text.into(),
        attachments: vec![],
        answers: answers.cloned(),
        reply: None,
    }
}

async fn is_asked(f: &Fixture, id: &ThreadId) -> RequestId {
    wait_for(&f.core, id, |t, _| {
        t.status == ThreadStatus::WaitingApproval
    })
    .await;
    let requests = thread_snapshot(&f.core, id).3;
    let mut open = requests.iter().filter(|r| r.status == RequestStatus::Open);
    let asked = open.next().expect("a question").id.clone();
    assert!(open.next().is_none());
    asked
}

fn is_open(f: &Fixture, id: &ThreadId, asked: &RequestId) -> bool {
    let requests = thread_snapshot(&f.core, id).3;
    let asked = requests.iter().find(|r| r.id == *asked);
    asked.is_some_and(|r| r.status == RequestStatus::Open)
}

async fn answers_with_a_message(f: &Fixture, id: &ThreadId) {
    f.core.handle(says(id, "one question", None)).await.unwrap();
    let asked = is_asked(f, id).await;
    // Not a command, what a button says for the person or what was written
    // before another question went, nor what goes into the running turn.
    let before = RequestId("another".into());
    for message in [
        says(id, "/compact", Some(&asked)),
        says(id, "Review the changes", None),
        says(id, "Not about this", Some(&before)),
    ] {
        f.core.handle(message).await.unwrap();
        assert!(is_open(f, id, &asked));
    }
    let steer = Request::Steer {
        thread_id: id.clone(),
        text: "Look here too".into(),
        attachments: vec![],
        reply: None,
    };
    // Whether the agent takes it or not.
    _ = f.core.handle(steer).await;
    assert!(is_open(f, id, &asked));

    let answer = says(id, "Neither", Some(&asked));
    f.core.handle(answer).await.unwrap();
    until_answered(f, id, &asked, "Neither").await;
    let queue = f.core.with_store(|s| s.queue(id)).unwrap();
    assert!(queue.iter().all(|waits| waits.text != "Neither"));
    let is_message =
        |i: &Item| matches!(&i.body, ItemBody::UserMessage { text, .. } if text == "Neither");
    wait_for(&f.core, id, |t, turns| {
        turns.len() >= 4 && turn_done(t, turns)
    })
    .await;
    let items = thread_snapshot(&f.core, id).2;
    assert!(!items.iter().any(is_message), "said once");
    // Once more, too late: it isn't lost.
    let again = says(id, "Neither", Some(&asked));
    f.core.handle(again).await.unwrap();
    until_item(f, id, is_message).await;
}

async fn until_answered(f: &Fixture, id: &ThreadId, asked: &RequestId, words: &str) {
    wait_for(&f.core, id, |_, _| !is_open(f, id, asked)).await;
    let requests = thread_snapshot(&f.core, id).3;
    let asked = requests.iter().find(|r| r.id == *asked).unwrap();
    let reply = asked.reply.as_ref().expect("an answer");
    assert_eq!(reply.answers[0].answers, [words]);
}

async fn until_item(f: &Fixture, id: &ThreadId, is_it: impl Fn(&Item) -> bool) {
    wait_for(&f.core, id, |_, _| {
        thread_snapshot(&f.core, id).2.iter().any(&is_it)
    })
    .await;
}

async fn its_files_come_beside_it(f: &Fixture, id: &ThreadId) {
    f.core.handle(says(id, "one question", None)).await.unwrap();
    let asked = is_asked(f, id).await;
    let file = f._dir.path().join("notes.txt");
    std::fs::write(&file, "one").unwrap();
    let file = loft_protocol::Attachment {
        name: "notes.txt".into(),
        mime: "text/plain".into(),
        data: loft_protocol::Bytes(Vec::new()),
        path: Some(file.to_string_lossy().into_owned()),
    };
    let mut answer = says(id, "Neither", Some(&asked));
    if let Request::Enqueue { attachments, .. } = &mut answer {
        attachments.push(file);
    }
    f.core.handle(answer).await.unwrap();
    until_answered(f, id, &asked, "Neither").await;
    let is_beside = |i: &Item| matches!(&i.body, ItemBody::UserMessage { attachments, .. } if attachments.len() == 1);
    until_item(f, id, is_beside).await;
}

/// The question goes in the moment between. What the person stopped or put
/// away in it isn't begun again.
#[tokio::test]
async fn an_answer_that_comes_too_late_reaches_the_chat_in_a_project_too() {
    use crate::project_tests::until;
    type Gone = fn(&ThreadId, &RequestId) -> Request;
    let settles: Gone = |id, asked| Request::RespondRequest {
        thread_id: id.clone(),
        request_id: asked.clone(),
        decision: DecisionKind::Deny,
        reply: None,
    };
    let stops: Gone = |id, _| Request::Interrupt {
        thread_id: id.clone(),
    };
    let ways: [(Gone, bool); 2] = [(settles, true), (stops, false)];
    for (gone, goes_on) in ways {
        let f = fixture();
        let thread = new_thread(&f.core, f._dir.path()).await;
        let (id, project) = (&thread.id, &thread.project_id);
        f.core.handle(says(id, "one question", None)).await.unwrap();
        let asked = is_asked(&f, id).await;
        until("it waits for words", || f.core.asks_for_words(id)).await;
        let held = f.core.hold_steps(project).await;
        let (core, answer) = (f.core.clone(), says(id, "Neither", Some(&asked)));
        let answers = tokio::spawn(async move { core.handle(answer).await });
        until("it was heard", || !f.core.asks_for_words(id)).await;
        let (core, gone) = (f.core.clone(), gone(id, &asked));
        let goes = tokio::spawn(async move { core.handle(gone).await });
        until("the question is gone", || !is_open(&f, id, &asked)).await;
        wait_for(&f.core, id, turn_done).await;
        drop(held);
        answers.await.unwrap().unwrap();
        goes.await.unwrap().unwrap();
        let said = |text: &str| text.contains("after it was closed: Neither");
        let queue = || f.core.with_store(|s| s.queue(id)).unwrap();
        if goes_on {
            let is_it = |i: &Item| matches!(&i.body, ItemBody::UserMessage { text, from: Some(MessageFrom::Answer { .. }), .. } if said(text));
            until_item(&f, id, is_it).await;
            wait_for(&f.core, id, turn_done).await;
        } else {
            until("it waits", || queue().len() == 1).await;
            assert_eq!((&queue()[0].text[..], &queue()[0].from), ("Neither", &None));
            assert_eq!(thread_snapshot(&f.core, id).1.len(), 1, "it was stopped");
        }
        // Once, and nowhere else.
        let items = thread_snapshot(&f.core, id).2;
        let is_told = |i: &&Item| matches!(&i.body, ItemBody::UserMessage { text, .. } if text.contains("Neither"));
        let (told, waits) = (items.iter().filter(is_told).count(), queue().len());
        assert_eq!((told, waits), if goes_on { (1, 0) } else { (0, 1) });
    }
}

/// It has a place for each: a message is one more thing for later. So it is
/// for what only a yes or a no answers.
#[tokio::test]
async fn a_message_answers_no_form_and_allows_nothing() {
    let f = fixture();
    for id in chats_of_every_kind(&f).await {
        for prompt in ["a question for you", "please approve this"] {
            f.core.handle(says(&id, prompt, None)).await.unwrap();
            let asked = is_asked(&f, &id).await;
            let message = says(&id, "Yes", Some(&asked));
            f.core.handle(message).await.unwrap();
            assert!(is_open(&f, &id, &asked), "{prompt}");
            let no = Request::RespondRequest {
                thread_id: id.clone(),
                request_id: asked,
                decision: DecisionKind::Deny,
                reply: None,
            };
            f.core.handle(no).await.unwrap();
            wait_for(&f.core, &id, turn_done).await;
            until_item(
                &f,
                &id,
                |i| matches!(&i.body, ItemBody::UserMessage { text, .. } if text == "Yes"),
            )
            .await;
            wait_for(&f.core, &id, turn_done).await;
        }
    }
}

#[tokio::test]
async fn approving_a_plan_leaves_read_only_mode() {
    let f = fixture();
    let thread = new_thread(&f.core, f._dir.path()).await;
    f.core
        .handle(Request::SetPermissionMode {
            thread_id: thread.id.clone(),
            mode: Some(PermissionMode::ReadOnly),
            id: None,
            agent: None,
        })
        .await
        .unwrap();
    f.core
        .handle(Request::SendMessage {
            thread_id: thread.id.clone(),
            text: "make a plan".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_for(&f.core, &thread.id, |t, _| {
        t.status == ThreadStatus::WaitingApproval
    })
    .await;
    let (_, _, _, requests) = thread_snapshot(&f.core, &thread.id);
    assert_eq!(requests[0].kind, loft_protocol::RequestKind::Plan);
    assert!(requests[0].plan().is_some_and(|p| p.contains("greet")));
    f.core
        .handle(Request::RespondRequest {
            thread_id: thread.id.clone(),
            request_id: requests[0].id.clone(),
            decision: DecisionKind::AllowSession,
            reply: None,
        })
        .await
        .unwrap();
    wait_for(&f.core, &thread.id, turn_done).await;
    let (thread_now, _, _, _) = thread_snapshot(&f.core, &thread.id);
    assert_eq!(
        thread_now.permission_mode,
        Some(PermissionMode::AcceptEdits)
    );
}

#[tokio::test]
async fn deny_and_stop_interrupts() {
    let f = fixture();
    let thread = new_thread(&f.core, f._dir.path()).await;
    f.core
        .handle(Request::SendMessage {
            thread_id: thread.id.clone(),
            text: "approve please".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_for(&f.core, &thread.id, |t, _| {
        t.status == ThreadStatus::WaitingApproval
    })
    .await;
    let (_, _, _, requests) = thread_snapshot(&f.core, &thread.id);
    f.core
        .handle(Request::RespondRequest {
            thread_id: thread.id.clone(),
            request_id: requests[0].id.clone(),
            decision: DecisionKind::DenyAndStop,
            reply: None,
        })
        .await
        .unwrap();
    wait_for(&f.core, &thread.id, turn_done).await;
    let (_, turns, items, _) = thread_snapshot(&f.core, &thread.id);
    assert_eq!(turns[0].status, TurnStatus::Interrupted);
    let tool = items
        .iter()
        .find(|i| matches!(i.body, ItemBody::ToolCall { .. }))
        .unwrap();
    assert_eq!(tool.status, ItemStatus::Declined);
}

#[tokio::test]
async fn failed_turn_records_error_item() {
    let f = fixture();
    let thread = new_thread(&f.core, f._dir.path()).await;
    f.core
        .handle(Request::SendMessage {
            thread_id: thread.id.clone(),
            text: "please fail".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_for(&f.core, &thread.id, turn_done).await;
    let (_, turns, items, _) = thread_snapshot(&f.core, &thread.id);
    assert_eq!(turns[0].status, TurnStatus::Failed);
    assert!(
        items
            .iter()
            .any(|i| matches!(i.body, ItemBody::Error { .. }))
    );
}

/// What its agent left running goes on, so it isn't called failed before that
/// is over. If the daemon ends first, it is one all the same.
#[tokio::test]
async fn a_failed_thread_whose_agent_goes_on_fails_later() {
    for ends in ["by itself", "with its agent", "with the daemon"] {
        let f = fixture();
        let thread = new_thread(&f.core, f._dir.path()).await;
        let mut events = f.core.subscribe();
        let quick = ends == "by itself";
        let send = Request::SendMessage {
            thread_id: thread.id.clone(),
            text: format!("bgagents {} fail", if quick { "quick" } else { "" }),
            attachments: vec![],
        };
        f.core.handle(send).await.unwrap();
        wait_for(&f.core, &thread.id, turn_done).await;
        match ends {
            "by itself" => {}
            "with its agent" => f.core.stop_thread_actor(&thread.id).await.unwrap(),
            _ => {
                wait_for(&f.core, &thread.id, |t, _| t.is_waiting()).await;
                f.core.recover().unwrap();
                let status = f.core.load_thread(&thread.id).unwrap().status;
                assert_eq!(status, ThreadStatus::Error, "{ends}");
            }
        }
        wait_for(&f.core, &thread.id, |t, _| t.status == ThreadStatus::Error).await;
        while let Ok(event) = events.try_recv() {
            if let BusMsg::Event(event) = event
                && let Event::ThreadUpdated { thread } = &event.event
            {
                let is_failed = thread.status == ThreadStatus::Error;
                assert!(!is_failed || thread.waiting_on.is_empty(), "{ends}");
            }
        }
    }
}

/// The lists show a failed thread as one, from the end of that turn until the
/// next begins, also after a restart.
#[tokio::test]
async fn a_thread_whose_turn_failed_says_so() {
    let f = fixture();
    let thread = new_thread(&f.core, f._dir.path()).await;
    let mut events = f.core.subscribe();
    let send = async |text: &str, turns: usize| {
        let before = thread_snapshot(&f.core, &thread.id).0.status;
        let text = text.into();
        let send = Request::SendMessage {
            thread_id: thread.id.clone(),
            text,
            attachments: vec![],
        };
        f.core.handle(send).await.unwrap();
        wait_for(&f.core, &thread.id, |_, all| {
            all.len() == turns && all.iter().all(|t| t.status.is_terminal())
        })
        .await;
        before
    };
    let status = || f.core.load_thread(&thread.id).unwrap().status;
    assert_eq!(send("please fail", 1).await, ThreadStatus::Idle);
    assert_eq!(status(), ThreadStatus::Error);
    f.core.stop_thread_actor(&thread.id).await.unwrap();
    f.core.recover().unwrap();
    assert_eq!(status(), ThreadStatus::Error);
    // Nor does it forget that with the first thing it is asked.
    let mode = Request::SetPermissionMode {
        thread_id: thread.id.clone(),
        mode: Some(PermissionMode::AskAll),
        id: None,
        agent: None,
    };
    f.core.handle(mode).await.unwrap();
    f.core.stop_thread_actor(&thread.id).await.unwrap();
    assert_eq!(status(), ThreadStatus::Error);
    assert_eq!(send("and now", 2).await, ThreadStatus::Error);
    assert_eq!(status(), ThreadStatus::Idle);
    // Never idle first, which would be told as done.
    let mut seen = Vec::new();
    while let Ok(event) = events.try_recv() {
        if let BusMsg::Event(event) = event
            && let Event::ThreadUpdated { thread } = &event.event
            && seen.last() != Some(&thread.status)
        {
            seen.push(thread.status);
        }
    }
    use ThreadStatus::{Error, Idle, Running};
    let first = seen.iter().position(|status| *status == Running);
    let seen = seen.split_off(first.unwrap());
    assert_eq!(seen, [Running, Error, Running, Idle]);
}

/// What the person sees to in a failed thread doesn't undo that it failed, and
/// one that is put away waits for nobody.
#[tokio::test]
async fn a_failed_thread_is_one_again_once_it_was_answered() {
    let f = fixture();
    let thread = new_thread(&f.core, f._dir.path()).await;
    let fail = async || {
        let fail = Request::SendMessage {
            thread_id: thread.id.clone(),
            text: "please fail".into(),
            attachments: vec![],
        };
        f.core.handle(fail).await.unwrap();
        let turns = thread_snapshot(&f.core, &thread.id).1.len();
        wait_for(&f.core, &thread.id, |_, all| {
            all.len() == turns && turn_done(&thread, all)
        })
        .await;
    };
    fail().await;
    let is = async |status: ThreadStatus, waits: bool| {
        wait_for(&f.core, &thread.id, |t, _| {
            t.status == status && t.waits_for_person == waits
        })
        .await;
    };
    is(ThreadStatus::Error, true).await;
    let handle = f.core.thread_handle(&thread.id).unwrap();
    for reason in [Some("Sign in".to_owned()), None] {
        let status = match reason {
            Some(_) => ThreadStatus::WaitingApproval,
            None => ThreadStatus::Error,
        };
        handle.send(ThreadCmd::Handover { reason }).unwrap();
        is(status, true).await;
    }
    let ask = || {
        let title = "delete the automation “x”".into();
        f.core.ask_agent(&thread.id, title, "because".into())
    };
    let answer = answer_agent(&f.core, &thread.id, DecisionKind::Deny);
    tokio::join!(ask(), answer).0.unwrap_err();
    is(ThreadStatus::Error, true).await;
    // One whose question goes with its agent, and one put away with a question.
    let ends = async {
        is(ThreadStatus::WaitingApproval, true).await;
        f.core.stop_thread_actor(&thread.id).await.unwrap();
    };
    tokio::join!(ask(), ends).0.unwrap_err();
    is(ThreadStatus::Error, true).await;
    fail().await;
    let put_away = async {
        is(ThreadStatus::WaitingApproval, true).await;
        let archive = Request::ArchiveThread {
            thread_id: thread.id.clone(),
            force: true,
        };
        f.core.handle(archive).await.unwrap();
    };
    tokio::join!(ask(), put_away).0.unwrap_err();
    is(ThreadStatus::Archived, false).await;
}

#[tokio::test]
async fn a_failed_turn_is_asked_again_as_a_new_turn() {
    let f = fixture();
    let thread = new_thread(&f.core, f._dir.path()).await;
    f.core
        .handle(Request::SendMessage {
            thread_id: thread.id.clone(),
            text: "please fail".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_for(&f.core, &thread.id, turn_done).await;
    let (_, turns, _, _) = thread_snapshot(&f.core, &thread.id);
    let failed = turns[0].id.clone();
    let types = Request::SetDraft {
        thread_id: thread.id.clone(),
        text: "typed since".into(),
    };
    f.core.handle(types).await.unwrap();
    f.core
        .handle(Request::RetryTurn {
            thread_id: thread.id.clone(),
            turn_id: failed,
        })
        .await
        .unwrap();
    // Nothing left the message box.
    let draft = thread_snapshot(&f.core, &thread.id).0.draft;
    assert_eq!(draft.as_deref(), Some("typed since"));
    wait_for(&f.core, &thread.id, |_, turns| {
        turns.len() == 2 && turns[1].status.is_terminal()
    })
    .await;
    let (_, turns, items, _) = thread_snapshot(&f.core, &thread.id);
    let asked: Vec<&str> = items
        .iter()
        .filter_map(|i| match &i.body {
            ItemBody::UserMessage { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(asked, ["please fail", "please fail"]);
    assert!(items.iter().any(|i| {
        matches!(i.body, ItemBody::UserMessage { .. }) && i.turn_id.as_ref() == Some(&turns[1].id)
    }));

    // A turn that isn't there: nothing is sent.
    let err = f
        .core
        .handle(Request::RetryTurn {
            thread_id: thread.id.clone(),
            turn_id: loft_protocol::TurnId::new(),
        })
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
}

#[tokio::test]
async fn recovery_after_crash_interrupts_running_turns() {
    let f = fixture();
    let thread = new_thread(&f.core, f._dir.path()).await;
    f.core
        .handle(Request::SendMessage {
            thread_id: thread.id.clone(),
            text: "approve".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    // Its agent has begun, and waits for as long as it takes.
    let has_begun = |item: &loft_protocol::Item| matches!(&item.body, ItemBody::ToolCall { .. });
    wait_for(&f.core, &thread.id, |thread, _| {
        let items = f.core.with_store(|s| s.items(&thread.id)).unwrap();
        items.iter().any(has_begun)
    })
    .await;

    // Simulate a crash: open a second core on the same database.
    let core2 = Core::new(
        Store::open(&f.db).unwrap(),
        vec![Arc::new(FakeHarness)],
        CoreOptions::default(),
    );
    assert_eq!(core2.recover().unwrap(), 1);
    let (thread_now, turns, _, _) = thread_snapshot(&core2, &thread.id);
    assert_eq!(turns[0].status, TurnStatus::Interrupted);
    assert_eq!(thread_now.status, ThreadStatus::Idle);

    // The next message resumes the same native session.
    let session_before = thread_now.native_session_id.clone();
    core2
        .handle(Request::SendMessage {
            thread_id: thread.id.clone(),
            text: "after crash".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_for(&core2, &thread.id, |_, turns| {
        turns.len() == 2 && turns[1].status.is_terminal()
    })
    .await;
    let (thread_after, _, _, _) = thread_snapshot(&core2, &thread.id);
    assert_eq!(thread_after.native_session_id, session_before);
}

/// What nobody has seen stays so over a restart, until it is seen.
#[tokio::test]
async fn an_unread_chat_is_unread_after_a_restart() {
    let f = fixture();
    let thread = new_thread(&f.core, f._dir.path()).await;
    let before = thread_snapshot(&f.core, &thread.id).0;
    assert_eq!((before.is_unread, before.used_at_ms), (false, None));
    f.core
        .handle(Request::SendMessage {
            thread_id: thread.id.clone(),
            text: "hello".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_for(&f.core, &thread.id, |t, turns| {
        turn_done(t, turns) && t.is_unread
    })
    .await;
    let used = thread_snapshot(&f.core, &thread.id).0.used_at_ms;
    assert!(used.is_some());

    let core2 = Core::new(
        Store::open(&f.db).unwrap(),
        vec![Arc::new(FakeHarness)],
        CoreOptions::default(),
    );
    core2.recover().unwrap();
    let listed = |core: &Core| {
        let Snapshot::Workspace { threads, .. } = core.snapshot(&Topic::Workspace).unwrap() else {
            panic!()
        };
        let is_it = |t: &&Thread| t.id == thread.id;
        let it = threads.iter().find(is_it).unwrap();
        (it.is_unread, it.used_at_ms)
    };
    assert_eq!(listed(&core2), (true, used));

    // Seen in one window, every window hears it. A chat that is gone is no reason to refuse.
    let mut bus = core2.subscribe();
    let seen = Request::MarkSeen {
        thread_ids: vec![ThreadId::new(), thread.id.clone()],
    };
    core2.handle(seen.clone()).await.unwrap();
    let Ok(BusMsg::Event(heard)) = bus.try_recv() else {
        panic!("nothing was said")
    };
    let Event::ThreadUpdated { thread: heard } = &heard.event else {
        panic!("{heard:?}")
    };
    assert!(heard.id == thread.id && !heard.is_unread);
    // (Reading it is no use of it.)
    assert_eq!(listed(&core2), (false, used));
    // Seen already: nothing more to say.
    core2.handle(seen).await.unwrap();
    assert!(bus.try_recv().is_err());
    // There is an end to how many are looked for.
    let thread_ids = (0..1_001).map(|_| ThreadId::new()).collect();
    let refused = core2.handle(Request::MarkSeen { thread_ids }).await;
    assert_eq!(refused.unwrap_err().code, ErrorCode::BadRequest);
}

/// It stands in lists, menus and questions.
#[tokio::test]
async fn a_name_is_one_line_with_an_end() {
    let f = fixture();
    let thread = new_thread(&f.core, f._dir.path()).await;
    let name = format!("  Two\nlines \u{202e} and {}", "more ".repeat(100));
    let rename = Request::RenameThread {
        thread_id: thread.id.clone(),
        title: name.clone(),
    };
    f.core.handle(rename).await.unwrap();
    let title = thread_snapshot(&f.core, &thread.id).0.title;
    assert!(title.starts_with("Two lines and more more"), "{title}");
    assert_eq!(title.chars().count(), 201);
    let rename = Request::RenameProject {
        project_id: thread.project_id.clone(),
        name,
    };
    let Response::Project { project } = f.core.handle(rename).await.unwrap() else {
        panic!()
    };
    // (A project's is shorter: `loft_protocol::project_name`.)
    assert!(
        project.name.starts_with("Two lines  and more more"),
        "{}",
        project.name
    );
    assert!((75..=80).contains(&project.name.chars().count()));
}

#[tokio::test]
async fn unknown_harness_and_missing_thread_are_errors() {
    let f = fixture();
    let err = f
        .core
        .handle(Request::Interrupt {
            thread_id: ThreadId::new(),
        })
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
    let err = f
        .core
        .handle(Request::AddProject {
            path: "/definitely/not/here".into(),
            name: None,
        })
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::BadRequest);
}

pub(crate) fn git(dir: &std::path::Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .current_dir(dir)
        // Not what this computer's git is set to, such as signing every commit.
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// A remote that is slow holds up nobody else's copy: it is asked before this
/// one's turn comes, and not again then.
#[tokio::test]
async fn a_copy_s_start_is_fetched_before_its_turn() {
    let dir = tempfile::tempdir().unwrap();
    let at = |name: &str| dir.path().join(name);
    let (repo, remote, other) = (at("repo"), at("remote"), at("other"));
    std::fs::create_dir_all(&repo).unwrap();
    let commits = |repo: &std::path::Path, message: &str| {
        let who = ["-c", "user.name=t", "-c", "user.email=t@t"];
        let commit = ["commit", "-q", "--allow-empty", "-m", message];
        git(repo, &[&who[..], &commit].concat());
        git(repo, &["rev-parse", "HEAD"])
    };
    git(&repo, &["init", "-q", "-b", "main"]);
    commits(&repo, "first");
    git(dir.path(), &["clone", "-q", "--bare", "repo", "remote"]);
    git(dir.path(), &["clone", "-q", "remote", "other"]);
    let origin = remote.to_str().unwrap();
    git(&repo, &["remote", "add", "origin", origin]);
    git(&repo, &["fetch", "-q", "origin"]);
    let _lets = crate::git_filters::all_allowed(&repo);
    let core = Core::new(
        Store::open(&at("db.sqlite")).unwrap(),
        vec![Arc::new(FakeHarness)],
        CoreOptions {
            worktrees_dir: at("worktrees"),
            ..Default::default()
        },
    );
    let id = new_thread(&core, &repo).await.id;
    core.set_thread_workspace(&id, true, None).unwrap();
    let pushed = commits(&other, "second");
    git(&other, &["push", "-q", "origin", "main"]);

    let making = core.worktree_lock.lock().await;
    let says = |text: &str| {
        core.handle(Request::SendMessage {
            thread_id: id.clone(),
            text: text.into(),
            attachments: vec![],
        })
    };
    // A second one meanwhile stays the second.
    let sends = async { tokio::join!(says("Go"), says("And on")) };
    let is_fetched = async {
        while git(&repo, &["rev-parse", "origin/main"]) != pushed {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        commits(&other, "third");
        git(&other, &["push", "-q", "origin", "main"]);
        drop(making);
    };
    let both = async { tokio::join!(sends, is_fetched) };
    let ((first, second), ()) = tokio::time::timeout(Duration::from_secs(60), both)
        .await
        .expect("it waits for its turn before it fetches");
    first.unwrap();
    // (Refused, if the first is answered no sooner.)
    drop(second);
    wait_for(&core, &id, turn_done).await;
    let ThreadWorkspace::Worktree { path, branch, .. } = core.load_thread(&id).unwrap().workspace
    else {
        panic!("no copy")
    };
    assert_eq!(branch, "aere/go");
    let copy = PathBuf::from(path);
    assert!(copy.starts_with(at("worktrees")), "{}", copy.display());
    assert_eq!(git(&copy, &["rev-parse", "HEAD"]), pushed);
}

/// One that still waits for its remote holds up no other's deletion.
#[tokio::test]
async fn a_chat_that_gets_its_place_is_deleted_after() {
    let f = fixture();
    git(f._dir.path(), &["init", "-q", "-b", "main"]);
    let waits = new_thread(&f.core, f._dir.path()).await.id;
    let other = new_thread(&f.core, f._dir.path()).await.id;
    f.core.set_thread_workspace(&waits, true, None).unwrap();
    let its_turn = f.core.place_turn(&waits).await;
    let mut goes = std::pin::pin!(f.core.delete_thread(&waits));
    let early = tokio::time::timeout(Duration::from_millis(200), &mut goes).await;
    assert!(early.is_err());
    let gone = tokio::time::timeout(Duration::from_secs(30), f.core.delete_thread(&other)).await;
    gone.expect("the other's deletion waits").unwrap();
    drop(its_turn);
    goes.await.unwrap();
    assert!(f.core.load_thread(&waits).is_err());
}

#[tokio::test]
async fn worktree_thread_created_on_first_message_merged_and_archived() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.name", "t"]);
    git(&repo, &["config", "user.email", "t@t"]);
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "init"]);
    let worktrees = dir.path().join("worktrees");
    let core = Core::new(
        Store::open(&dir.path().join("db.sqlite")).unwrap(),
        vec![Arc::new(FakeHarness)],
        CoreOptions {
            flush_interval: Duration::from_millis(20),
            worktrees_dir: worktrees.clone(),
            ..Default::default()
        },
    );
    let thread = new_thread(&core, &repo).await;
    assert_eq!(
        thread.workspace,
        ThreadWorkspace::Local,
        "mode `ask` starts local"
    );

    let Response::Thread { thread } = core
        .handle(Request::SetThreadWorkspace {
            thread_id: thread.id.clone(),
            worktree: true,
            base: None,
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(
        thread.workspace,
        ThreadWorkspace::NewWorktree { base: None }
    );

    core.handle(Request::SendMessage {
        thread_id: thread.id.clone(),
        text: "Add a greet() function!".into(),
        attachments: vec![],
    })
    .await
    .unwrap();
    wait_for(&core, &thread.id, turn_done).await;
    let (thread, turns, _, _) = thread_snapshot(&core, &thread.id);
    let ThreadWorkspace::Worktree { path, branch, base } = thread.workspace.clone() else {
        panic!("{:?}", thread.workspace)
    };
    assert_eq!(branch, "aere/add-a-greet-function");
    assert_eq!(base, "main");
    assert_eq!(thread.cwd, path);
    let wt = PathBuf::from(&path);
    assert!(wt.starts_with(worktrees.join("repo")), "{path}");
    assert_eq!(git(&wt, &["branch", "--show-current"]), branch);
    assert!(
        turns[0].checkpoint_before.is_some(),
        "checkpoints in the worktree"
    );

    // The workspace is fixed once the thread has started.
    assert!(
        core.handle(Request::SetThreadWorkspace {
            thread_id: thread.id.clone(),
            worktree: false,
            base: None,
        })
        .await
        .is_err()
    );

    // The agent's (uncommitted) edits merge back into main as one commit.
    std::fs::write(wt.join("greet.py"), "def greet(): ...\n").unwrap();
    let look = Request::LookAtMerge {
        thread_id: thread.id.clone(),
    };
    let Response::Merge { look: found } = core.handle(look.clone()).await.unwrap() else {
        panic!()
    };
    assert_eq!((found.uncommitted, found.is_nothing), (1, false));
    assert_eq!((found.branch, found.base), (branch.clone(), base.clone()));
    assert!(!repo.join("greet.py").exists(), "it only looked");
    let has_work = || core.load_thread(&thread.id).unwrap().glance.has_work;
    assert!(has_work());
    let Response::Text { text } = core
        .handle(Request::MergeThread {
            thread_id: thread.id.clone(),
            message: None,
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    assert!(text.starts_with("Merged 1 file into main"), "{text}");
    assert!(repo.join("greet.py").exists());
    assert_eq!(
        git(&repo, &["log", "-1", "--format=%s"]),
        "Add a greet() function!"
    );
    crate::project_tests::until("its work is in", || !has_work()).await;
    let Response::Merge { look: found } = core.handle(look).await.unwrap() else {
        panic!()
    };
    assert!(found.is_nothing, "{found:?}");

    // Archiving refuses a dirty worktree unless forced, then removes it.
    std::fs::write(wt.join("wip.txt"), "x").unwrap();
    let err = core
        .handle(Request::ArchiveThread {
            thread_id: thread.id.clone(),
            force: false,
        })
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Conflict);
    let Response::Thread { thread } = core
        .handle(Request::ArchiveThread {
            thread_id: thread.id.clone(),
            force: true,
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(thread.status, ThreadStatus::Archived);
    assert!(!wt.exists());
    assert_eq!(
        git(&repo, &["branch", "--list", &branch]).trim_start_matches("* "),
        branch,
        "branch kept"
    );

    // Unarchive re-creates the worktree from the kept branch.
    let Response::Thread { thread } = core
        .handle(Request::UnarchiveThread {
            thread_id: thread.id.clone(),
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(thread.status, ThreadStatus::Idle);
    assert_eq!(git(&wt, &["branch", "--show-current"]), branch);
    assert!(wt.join("greet.py").exists(), "merged work is on the branch");

    // Renames go through the actor, so they stick.
    let Response::Thread { thread } = core
        .handle(Request::RenameThread {
            thread_id: thread.id.clone(),
            title: "  Greeting work ".into(),
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(thread.title, "Greeting work");
    let (thread, ..) = thread_snapshot(&core, &thread.id);
    assert_eq!(thread.title, "Greeting work");
}

#[tokio::test]
async fn merged_worktree_cleaned_up_then_made_again_in_the_same_folder() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.name", "t"]);
    git(&repo, &["config", "user.email", "t@t"]);
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "init"]);
    let core = Core::new(
        Store::open(&dir.path().join("db.sqlite")).unwrap(),
        vec![Arc::new(FakeHarness)],
        CoreOptions {
            flush_interval: Duration::from_millis(20),
            worktrees_dir: dir.path().join("worktrees"),
            ..Default::default()
        },
    );
    let thread = new_thread(&core, &repo).await;
    core.handle(Request::SetThreadWorkspace {
        thread_id: thread.id.clone(),
        worktree: true,
        base: None,
    })
    .await
    .unwrap();
    core.handle(Request::SendMessage {
        thread_id: thread.id.clone(),
        text: "Add a greet() function".into(),
        attachments: vec![],
    })
    .await
    .unwrap();
    wait_for(&core, &thread.id, turn_done).await;
    let (thread, ..) = thread_snapshot(&core, &thread.id);
    let session = thread.native_session_id.clone().expect("a session");
    let ThreadWorkspace::Worktree { path, branch, .. } = thread.workspace.clone() else {
        panic!("{:?}", thread.workspace)
    };
    let wt = PathBuf::from(&path);

    // Not in main yet: nothing to clean up.
    std::fs::write(wt.join("greet.py"), "def greet(): ...\n").unwrap();
    let err = core
        .handle(Request::CleanUpWorktree {
            thread_id: thread.id.clone(),
        })
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Conflict, "{}", err.message);
    assert!(wt.exists());

    // Merged: the thread says so, and cleaning up removes the worktree and
    // its branch.
    core.handle(Request::MergeThread {
        thread_id: thread.id.clone(),
        message: None,
    })
    .await
    .unwrap();
    wait_for(&core, &thread.id, |t, _| t.landed).await;
    let Response::Thread { thread } = core
        .handle(Request::CleanUpWorktree {
            thread_id: thread.id.clone(),
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    let ThreadWorkspace::Released { tip: Some(tip), .. } = thread.workspace.clone() else {
        panic!("{:?}", thread.workspace)
    };
    assert!(!thread.landed);
    assert_eq!(thread.status, ThreadStatus::Idle, "the thread stays");
    assert!(!wt.exists());
    assert_eq!(git(&repo, &["branch", "--list", &branch]), "");

    // The deleted branch can come back where it was.
    let Response::Thread { thread } = core
        .handle(Request::RestoreBranch {
            thread_id: thread.id.clone(),
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    assert!(matches!(
        thread.workspace,
        ThreadWorkspace::Released { tip: None, .. }
    ));
    assert_eq!(git(&repo, &["rev-parse", &branch]), tip);
    git(&repo, &["branch", "-D", &branch]);

    // The next message makes a new worktree in the same folder, from main
    // as it is now, and the agent carries on its session, told why.
    core.handle(Request::SendMessage {
        thread_id: thread.id.clone(),
        text: "Now add a farewell() too".into(),
        attachments: vec![],
    })
    .await
    .unwrap();
    wait_for(&core, &thread.id, |_, turns| {
        turns.len() == 2 && turns[1].status.is_terminal()
    })
    .await;
    let (thread, _, items, _) = thread_snapshot(&core, &thread.id);
    let ThreadWorkspace::Worktree {
        path: again,
        branch: branch_again,
        base,
    } = thread.workspace.clone()
    else {
        panic!("{:?}", thread.workspace)
    };
    assert_eq!(again, path, "same folder");
    assert_eq!(thread.cwd, path);
    assert_eq!(branch_again, branch, "the old name, free again");
    assert_eq!(base, "main");
    assert!(
        wt.join("greet.py").exists(),
        "starts from main, merged work in"
    );
    assert_eq!(thread.native_session_id.as_deref(), Some(session.as_str()));
    assert!(items.iter().any(|i| matches!(&i.body,
        ItemBody::Notice { text, .. } if text.starts_with(&format!("New worktree on {branch}")))));
    assert!(
        items.iter().any(|i| matches!(&i.body,
        ItemBody::AssistantMessage { text } if text.contains("worktree (branch"))),
        "the agent is told"
    );

    // Archiving a landed thread drops its branch too; unarchiving leaves
    // the worktree to the next message.
    std::fs::write(wt.join("farewell.py"), "def farewell(): ...\n").unwrap();
    core.handle(Request::MergeThread {
        thread_id: thread.id.clone(),
        message: None,
    })
    .await
    .unwrap();
    let Response::Thread { thread } = core
        .handle(Request::ArchiveThread {
            thread_id: thread.id.clone(),
            force: false,
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    assert!(
        matches!(
            thread.workspace,
            ThreadWorkspace::Released { tip: Some(_), .. }
        ),
        "{:?}",
        thread.workspace
    );
    assert!(!wt.exists());
    assert_eq!(git(&repo, &["branch", "--list", &branch]), "");
    let Response::Thread { thread } = core
        .handle(Request::UnarchiveThread {
            thread_id: thread.id.clone(),
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(thread.status, ThreadStatus::Idle);
    assert!(matches!(thread.workspace, ThreadWorkspace::Released { .. }));
    assert!(!wt.exists());

    // Leftovers: a branch with nothing of its own goes, one with work not
    // in main stays.
    git(&repo, &["branch", "aere/old", "main"]);
    git(&repo, &["switch", "-q", "-c", "aere/wip"]);
    std::fs::write(repo.join("wip.txt"), "wip\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "wip"]);
    git(&repo, &["switch", "-q", "main"]);
    let Response::WorktreeLeftovers { leftovers } =
        core.handle(Request::WorktreeLeftovers).await.unwrap()
    else {
        panic!()
    };
    let find = |name: &str| {
        leftovers
            .iter()
            .find(|l| l.branch.as_deref() == Some(name))
            .unwrap_or_else(|| panic!("{name} in {leftovers:?}"))
            .clone()
    };
    assert!(find("aere/old").landed);
    let wip = find("aere/wip");
    assert!(!wip.landed);
    assert_eq!(wip.ahead, 1);
    let Response::Text { text } = core
        .handle(Request::RemoveWorktreeLeftovers { leftovers })
        .await
        .unwrap()
    else {
        panic!()
    };
    assert!(text.starts_with("Removed 1 branch"), "{text}");
    assert_eq!(git(&repo, &["branch", "--list", "aere/old"]), "");
    assert_ne!(git(&repo, &["branch", "--list", "aere/wip"]), "");
}

#[tokio::test]
async fn automatic_cleanup_never_deletes_a_remote_branch() {
    let dir = tempfile::tempdir().unwrap();
    let (repo, remote) = (dir.path().join("repo"), dir.path().join("remote.git"));
    std::fs::create_dir_all(&repo).unwrap();
    git(dir.path(), &["init", "-q", "--bare", "remote.git"]);
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.name", "t"]);
    git(&repo, &["config", "user.email", "t@t"]);
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "init"]);
    git(
        &repo,
        &["remote", "add", "origin", &remote.to_string_lossy()],
    );
    git(&repo, &["push", "-q", "-u", "origin", "main"]);
    let _lets = crate::git_filters::all_allowed(&repo);
    let mut config = loft_config::Config::default();
    config.worktrees.cleanup = "auto".into();
    config.worktrees.delete_remote_branch = true;
    let core = Core::new(
        Store::open(&dir.path().join("db.sqlite")).unwrap(),
        vec![Arc::new(FakeHarness)],
        CoreOptions {
            flush_interval: Duration::from_millis(20),
            worktrees_dir: dir.path().join("worktrees"),
            config,
            ..Default::default()
        },
    );
    let thread = new_thread(&core, &repo).await;
    core.handle(Request::SetThreadWorkspace {
        thread_id: thread.id.clone(),
        worktree: true,
        base: None,
    })
    .await
    .unwrap();
    core.handle(Request::SendMessage {
        thread_id: thread.id.clone(),
        text: "Add notes".into(),
        attachments: vec![],
    })
    .await
    .unwrap();
    wait_for(&core, &thread.id, turn_done).await;
    let (thread, ..) = thread_snapshot(&core, &thread.id);
    let ThreadWorkspace::Worktree { path, branch, .. } = thread.workspace.clone() else {
        panic!("{:?}", thread.workspace)
    };
    let wt = PathBuf::from(&path);
    // Pushed, its pull request merged on GitHub (here: main took it).
    std::fs::write(wt.join("notes.txt"), "notes\n").unwrap();
    git(&wt, &["add", "."]);
    git(&wt, &["commit", "-qm", "notes"]);
    git(&wt, &["push", "-q", "origin", &branch]);
    git(&repo, &["merge", "-q", "--squash", &branch]);
    git(&repo, &["commit", "-qm", "Add notes (#1)"]);
    git(&repo, &["push", "-q", "origin", "main"]);
    let head = git(&wt, &["rev-parse", "HEAD"]);
    core.thread_call(&thread.id, |reply| {
        crate::thread::ThreadCmd::SetPullRequest {
            pull_request: loft_protocol::PullRequest {
                number: 1,
                url: "https://github.com/a/b/pull/1".into(),
                title: "Add notes".into(),
                state: loft_protocol::PullRequestState::Merged,
                checks: Default::default(),
                review: None,
                head: Some(head),
                refreshed_at_ms: 0,
            },
            reply,
        }
    })
    .await
    .unwrap();

    // Cleaned up by itself: the worktree and local branch go, the remote
    // branch stays.
    core.check_landed(&thread.id, true).await;
    let (thread, ..) = thread_snapshot(&core, &thread.id);
    assert!(
        matches!(thread.workspace, ThreadWorkspace::Released { .. }),
        "{:?}",
        thread.workspace
    );
    assert!(!wt.exists());
    assert_eq!(git(&repo, &["branch", "--list", &branch]), "");
    assert_ne!(
        git(&remote, &["branch", "--list", &branch]),
        "",
        "the remote branch is kept"
    );
}

/// The hourly look at the worktrees asks their remotes for nothing when
/// cleaning up is turned off.
#[tokio::test]
async fn the_sweep_fetches_only_to_clean_up() {
    let dir = tempfile::tempdir().unwrap();
    let (repo, remote) = (dir.path().join("repo"), dir.path().join("remote.git"));
    std::fs::create_dir_all(&repo).unwrap();
    git(dir.path(), &["init", "-q", "--bare", "remote.git"]);
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.name", "t"]);
    git(&repo, &["config", "user.email", "t@t"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "init"]);
    let origin = remote.to_string_lossy();
    git(&repo, &["remote", "add", "origin", &origin]);
    git(&repo, &["push", "-q", "-u", "origin", "main"]);
    let _lets = crate::git_filters::all_allowed(&repo);
    let paths = scratch_paths(dir.path());
    let config_file = paths.config_file();
    let core = Core::new(
        Store::open(&dir.path().join("db.sqlite")).unwrap(),
        vec![Arc::new(FakeHarness)],
        CoreOptions {
            worktrees_dir: dir.path().join("worktrees"),
            paths: Some(paths),
            ..Default::default()
        },
    );
    let thread = new_thread(&core, &repo).await;
    core.handle(Request::SetThreadWorkspace {
        thread_id: thread.id.clone(),
        worktree: true,
        base: None,
    })
    .await
    .unwrap();
    core.handle(Request::SendMessage {
        thread_id: thread.id.clone(),
        text: "hello".into(),
        attachments: vec![],
    })
    .await
    .unwrap();
    wait_for(&core, &thread.id, turn_done).await;

    // Something new at the remote, which this copy forgets it knew.
    let old = git(&repo, &["rev-parse", "main"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "more"]);
    git(&repo, &["push", "-q", "origin", "main"]);
    let new = git(&repo, &["rev-parse", "main"]);
    let known = "refs/remotes/origin/main";
    git(&repo, &["update-ref", known, old.trim()]);
    for (cleanup, knows) in [("off", &old), ("offer", &new)] {
        let config = format!("[worktrees]\ncleanup = \"{cleanup}\"\n");
        std::fs::write(&config_file, config).unwrap();
        core.handle(Request::ReloadConfig).await.unwrap();
        core.check_all_landed().await;
        assert_eq!(&git(&repo, &["rev-parse", known]), knows, "{cleanup}");
    }
}

#[tokio::test]
async fn fork_gets_own_worktree_and_saved_context() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.name", "t"]);
    git(&repo, &["config", "user.email", "t@t"]);
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "init"]);
    let core = Core::new(
        Store::open(&dir.path().join("db.sqlite")).unwrap(),
        vec![Arc::new(FakeHarness)],
        CoreOptions {
            flush_interval: Duration::from_millis(20),
            worktrees_dir: dir.path().join("worktrees"),
            ..Default::default()
        },
    );
    let parent = new_thread(&core, &repo).await;
    core.handle(Request::SendMessage {
        thread_id: parent.id.clone(),
        text: "Make the greeting friendlier".into(),
        attachments: vec![],
    })
    .await
    .unwrap();
    wait_for(&core, &parent.id, turn_done).await;
    // Uncommitted work in the parent's checkout at fork time.
    std::fs::write(repo.join("a.txt"), "one\ntwo\n").unwrap();

    let Response::Forked { thread, draft } = core
        .handle(Request::ForkThread {
            thread_id: parent.id.clone(),
            harness: None,
            share_workspace: false,

            at_turn: None,
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    let p = thread.parent.clone().expect("parent link");
    assert_eq!(p.thread_id, parent.id);
    assert_eq!(
        p.kind,
        loft_protocol::ForkKind::Handoff,
        "fake has no native fork"
    );
    assert!(draft.is_none(), "the composer is for the next message");
    assert!(thread.draft.is_none());
    assert!(
        thread.is_started(),
        "forks stay in the sidebar after restarting"
    );
    let (_, turns, items, _) = thread_snapshot(&core, &thread.id);
    assert!(turns.is_empty(), "forking doesn't start agent work");
    let [context] = items.as_slice() else {
        panic!("{items:?}")
    };
    let ItemBody::ContextSummary { text } = &context.body else {
        panic!("{context:?}")
    };
    assert!(context.turn_id.is_none());
    assert!(text.contains("- Make the greeting friendlier"), "{text}");
    assert!(text.contains(&format!("thread `{}`", parent.id)));
    let ThreadWorkspace::Worktree { path, branch, base } = &thread.workspace else {
        panic!("{:?}", thread.workspace)
    };
    assert_eq!(branch, "aere/make-the-greeting-friendlier-fork");
    assert_eq!(base, "main");
    assert_eq!(
        std::fs::read_to_string(PathBuf::from(path).join("a.txt")).unwrap(),
        "one\ntwo\n",
        "fork starts from the parent's current state"
    );
    // The parent's checkout is untouched.
    assert_eq!(git(&repo, &["branch", "--show-current"]), "main");

    // Sharing the workspace instead keeps the parent's cwd.
    let Response::Forked { thread: shared, .. } = core
        .handle(Request::ForkThread {
            thread_id: parent.id.clone(),
            harness: None,
            share_workspace: true,

            at_turn: None,
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(shared.cwd, parent.cwd);

    // Context belongs to the fork itself and survives closing the app
    // before sending anything. The harness gets it with the next message;
    // the transcript records only what the user actually typed.
    let child_id = thread.id.clone();
    core.shutdown().await;
    let core = Core::new(
        Store::open(&dir.path().join("db.sqlite")).unwrap(),
        vec![Arc::new(FakeHarness)],
        CoreOptions {
            flush_interval: Duration::from_millis(20),
            worktrees_dir: dir.path().join("worktrees"),
            ..Default::default()
        },
    );
    core.handle(Request::SendMessage {
        thread_id: child_id.clone(),
        text: "fail this attempt".into(),
        attachments: vec![],
    })
    .await
    .unwrap();
    wait_for(&core, &child_id, turn_done).await;
    assert_eq!(
        thread_snapshot(&core, &child_id).1[0].status,
        TurnStatus::Failed
    );
    for (n, message) in ["Add a farewell too", "Use a warmer tone"]
        .iter()
        .enumerate()
    {
        core.handle(Request::SendMessage {
            thread_id: child_id.clone(),
            text: (*message).into(),
            attachments: vec![],
        })
        .await
        .unwrap();
        wait_for(&core, &child_id, |_, turns| {
            turns.len() == n + 2 && turns[n + 1].status.is_terminal()
        })
        .await;
        let (_, turns, items, _) = thread_snapshot(&core, &child_id);
        assert_eq!(turns[n + 1].status, TurnStatus::Completed);
        assert!(items.iter().any(|i| matches!(&i.body,
            ItemBody::UserMessage { text, .. } if text == message)));
        let reply = items
            .iter()
            .rev()
            .find_map(|i| match &i.body {
                ItemBody::AssistantMessage { text } => Some(text),
                _ => None,
            })
            .unwrap();
        if n == 0 {
            assert!(reply.contains("Make the greeting friendlier"), "{reply}");
            assert!(
                reply.contains("## Next message\nAdd a farewell too"),
                "{reply}"
            );
        } else {
            assert_eq!(
                reply,
                &format!("echo: {message}"),
                "context is included once"
            );
        }
    }
}

#[tokio::test]
async fn config_reload_applies_to_the_projects_opened_next() {
    let dir = tempfile::tempdir().unwrap();
    let [repo, next, last] = ["repo", "next", "last"].map(|name| {
        let repo = dir.path().join(name);
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["config", "user.name", "t"]);
        git(&repo, &["config", "user.email", "t@t"]);
        git(&repo, &["commit", "-qm", "init", "--allow-empty"]);
        repo
    });
    let paths = scratch_paths(dir.path());
    let config = paths.config_file();
    let core = Core::new(
        Store::open(&dir.path().join("db.sqlite")).unwrap(),
        vec![Arc::new(FakeHarness)],
        CoreOptions {
            paths: Some(paths),
            ..Default::default()
        },
    );
    let t = new_thread(&core, &repo).await;
    assert_eq!(t.workspace, ThreadWorkspace::Local);

    std::fs::write(&config, "[worktrees]\nmode = \"worktree\"\n").unwrap();
    core.handle(Request::ReloadConfig).await.unwrap();
    let t = new_thread(&core, &next).await;
    assert_eq!(t.workspace, ThreadWorkspace::NewWorktree { base: None });
    // One that is there already says itself how threads work in its folder.
    let t = new_thread(&core, &repo).await;
    assert_eq!(t.workspace, ThreadWorkspace::Local);

    // A broken file is reported and the last good config stays.
    std::fs::write(&config, "[worktrees\n").unwrap();
    let err = core.handle(Request::ReloadConfig).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::BadRequest);
    let t = new_thread(&core, &last).await;
    assert_eq!(t.workspace, ThreadWorkspace::NewWorktree { base: None });
}

// Its `gh` is a shell script.
#[cfg(unix)]
#[tokio::test]
async fn pull_request_pushes_branch_and_calls_gh() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.name", "t"]);
    git(&repo, &["config", "user.email", "t@t"]);
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "init"]);
    let remote = dir.path().join("remote.git");
    git(
        dir.path(),
        &[
            "init",
            "-q",
            "--bare",
            "-b",
            "main",
            remote.to_str().unwrap(),
        ],
    );
    git(
        &repo,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
    let _lets = crate::git_filters::all_allowed(&repo);
    // A stand-in `gh` that records its arguments and the PR body. Only
    // `pr create`: the thread's pull request is also asked about with
    // `pr view` (crate::pull_requests), here answered with "none".
    let bin = dir.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let gh = bin.join("gh");
    let log = dir.path().join("gh.log");
    loft_config::write_program(&gh,
        format!(
            "#!/bin/sh\n[ \"$2\" = create ] || {{ echo 'no pull requests found' >&2; exit 1; }}\necho \"$@\" > '{log}'\ncat >> '{log}'\necho https://github.com/acme/repo/pull/7\n",
            log = log.display()
        ),
    ).unwrap();
    let mut env: HashMap<String, String> = std::env::vars().collect();
    let path = format!(
        "{}:{}",
        bin.display(),
        env.get("PATH").cloned().unwrap_or_default()
    );
    env.insert("PATH".into(), path);
    let core = Core::new(
        Store::open(&dir.path().join("db.sqlite")).unwrap(),
        vec![Arc::new(FakeHarness)],
        CoreOptions {
            env: Arc::new(env),
            flush_interval: Duration::from_millis(20),
            worktrees_dir: dir.path().join("worktrees"),
            ..Default::default()
        },
    );
    let thread = new_thread(&core, &repo).await;
    core.handle(Request::SetThreadWorkspace {
        thread_id: thread.id.clone(),
        worktree: true,
        base: None,
    })
    .await
    .unwrap();
    core.handle(Request::SendMessage {
        thread_id: thread.id.clone(),
        text: "Add a changelog".into(),
        attachments: vec![],
    })
    .await
    .unwrap();
    wait_for(&core, &thread.id, turn_done).await;
    let (thread, ..) = thread_snapshot(&core, &thread.id);
    std::fs::write(PathBuf::from(&thread.cwd).join("CHANGELOG.md"), "# 1.0\n").unwrap();

    let Response::Text { text: url } = core
        .handle(Request::CreatePullRequest {
            thread_id: thread.id.clone(),
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(url, "https://github.com/acme/repo/pull/7");
    let branch = thread.workspace.branch().unwrap().to_owned();
    assert_eq!(
        git(&remote, &["log", "-1", "--format=%s", &branch]),
        "Add a changelog",
        "the agent's work was committed and pushed"
    );
    let gh_log = std::fs::read_to_string(&log).unwrap();
    assert!(
        gh_log.starts_with(&format!(
            "pr create --base main --head {branch} --title Add a changelog --body-file -"
        )),
        "{gh_log}"
    );
    assert!(gh_log.contains("## Requests") && gh_log.contains("- Add a changelog"));
}

#[tokio::test]
async fn revert_turn_restores_files_and_tells_the_agent() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.name", "t"]);
    git(&repo, &["config", "user.email", "t@t"]);
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "init"]);
    let core = Core::new(
        Store::open(&dir.path().join("db.sqlite")).unwrap(),
        vec![Arc::new(FakeHarness)],
        CoreOptions {
            flush_interval: Duration::from_millis(20),
            secrets_dir: dir.path().join("secrets"),
            ..Default::default()
        },
    );
    let thread = new_thread(&core, &repo).await;
    core.handle(Request::SendMessage {
        thread_id: thread.id.clone(),
        text: "edit things".into(),
        attachments: vec![],
    })
    .await
    .unwrap();
    wait_for(&core, &thread.id, turn_done).await;
    // What "the agent" did during the turn.
    std::fs::write(repo.join("a.txt"), "edited\n").unwrap();
    std::fs::write(repo.join("new.txt"), "new\n").unwrap();
    let (_, turns, ..) = thread_snapshot(&core, &thread.id);

    let Response::Text { text } = core
        .handle(Request::RevertTurn {
            thread_id: thread.id.clone(),
            turn_id: turns[0].id.clone(),
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(text, "Restored 2 files to how they were before turn 1.");
    assert_eq!(
        std::fs::read_to_string(repo.join("a.txt")).unwrap(),
        "one\n"
    );
    assert!(!repo.join("new.txt").exists());
    let (_, _, items, _) = thread_snapshot(&core, &thread.id);
    assert!(
        items
            .iter()
            .any(|i| matches!(&i.body, ItemBody::Notice { text: t, .. } if *t == text))
    );

    // The next prompt carries the note to the agent; the user's bubble doesn't.
    core.handle(Request::SendMessage {
        thread_id: thread.id.clone(),
        text: "continue".into(),
        attachments: vec![],
    })
    .await
    .unwrap();
    wait_for(&core, &thread.id, |_, turns| {
        turns.len() == 2 && turns[1].status.is_terminal()
    })
    .await;
    let (_, _, items, _) = thread_snapshot(&core, &thread.id);
    let echoed: String = items
        .iter()
        .filter_map(|i| match &i.body {
            ItemBody::AssistantMessage { text } => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert!(
        echoed.contains("user reverted the workspace files"),
        "{echoed}"
    );
    assert!(
        items
            .iter()
            .any(|i| matches!(&i.body, ItemBody::UserMessage { text, .. } if text == "continue"))
    );
}

#[tokio::test]
async fn worktree_setup_runs_before_the_first_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let make_repo = |name: &str, setup: &str| {
        let repo = dir.path().join(name);
        std::fs::create_dir_all(repo.join(".aere-agents")).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["config", "user.name", "t"]);
        git(&repo, &["config", "user.email", "t@t"]);
        std::fs::write(
            repo.join(".aere-agents/config.toml"),
            format!("[worktree]\nsetup = \"{setup}\"\ncopy = [\".env*\", \"secrets/*.json\"]\n"),
        )
        .unwrap();
        std::fs::write(repo.join(".gitignore"), ".env*\nsecrets/\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-qm", "init"]);
        std::fs::write(repo.join(".env"), "KEY=1\n").unwrap();
        std::fs::create_dir_all(repo.join("secrets")).unwrap();
        std::fs::write(repo.join("secrets/api.json"), "{}").unwrap();
        repo
    };
    let ok_repo = make_repo("ok", "echo ready > setup.txt");
    let bad_repo = make_repo("bad", "echo boom; exit 3");
    let core = Core::new(
        Store::open(&dir.path().join("db.sqlite")).unwrap(),
        vec![Arc::new(FakeHarness)],
        CoreOptions {
            flush_interval: Duration::from_millis(20),
            worktrees_dir: dir.path().join("worktrees"),
            ..Default::default()
        },
    );
    let mut results = Vec::new();
    for repo in [&ok_repo, &bad_repo] {
        let thread = new_thread(&core, repo).await;
        core.handle(Request::SetThreadWorkspace {
            thread_id: thread.id.clone(),
            worktree: true,
            base: None,
        })
        .await
        .unwrap();
        core.handle(Request::SendMessage {
            thread_id: thread.id.clone(),
            text: "go".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
        // The repository's own command: asked about first.
        answer_setup(&core, &thread.id, DecisionKind::AllowOnce).await;
        wait_for(&core, &thread.id, turn_done).await;
        results.push(thread_snapshot(&core, &thread.id));
    }

    let (thread, turns, items, _) = &results[0];
    let wt = PathBuf::from(&thread.cwd);
    assert_eq!(
        std::fs::read_to_string(wt.join("setup.txt")).unwrap(),
        "ready\n"
    );
    assert!(wt.join(".env").exists() && wt.join("secrets/api.json").exists());
    assert!(items.iter().any(|i| matches!(&i.body,
        ItemBody::Notice { text, .. } if text.starts_with("Worktree set up: `echo ready > setup.txt`"))));
    // The turn's checkpoint was taken after setup, so its diff excludes it.
    assert!(turns[0].checkpoint_before.is_some());

    let (_, _, items, _) = &results[1];
    assert!(items.iter().any(|i| matches!(&i.body,
        ItemBody::Notice { level: loft_protocol::NoticeLevel::Warning, text } if text.contains("boom"))));
    let echoed: String = items
        .iter()
        .filter_map(|i| match &i.body {
            ItemBody::AssistantMessage { text } => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert!(echoed.contains("setup command failed"), "{echoed}");
}

/// Wait for the worktree setup's request and answer it; returns the
/// command it asked about.
async fn answer_setup(core: &Arc<Core>, thread: &ThreadId, decision: DecisionKind) -> String {
    let (answer, cmd) = setup_answer(core, thread, decision).await;
    core.handle(answer).await.unwrap();
    cmd
}

async fn setup_answer(
    core: &Arc<Core>,
    thread: &ThreadId,
    decision: DecisionKind,
) -> (Request, String) {
    wait_for(core, thread, |t, _| {
        t.status == ThreadStatus::WaitingApproval
    })
    .await;
    let (_, _, _, requests) = thread_snapshot(core, thread);
    let request = requests
        .iter()
        .find(|r| r.status == RequestStatus::Open)
        .unwrap();
    assert!(request.title.starts_with("Worktree setup: "));
    let answer = Request::RespondRequest {
        thread_id: thread.clone(),
        request_id: request.id.clone(),
        decision,
        reply: None,
    };
    let cmd = request.detail["input"]["command"].as_str().unwrap();
    (answer, cmd.to_owned())
}

/// A project's setup command comes from its own config (a cloned
/// repository's, or one an agent edited): it runs only once the person
/// allowed that very command, and is asked about again when it changes.
#[tokio::test]
async fn a_projects_setup_command_runs_only_once_allowed() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(repo.join(".aere-agents")).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.name", "t"]);
    git(&repo, &["config", "user.email", "t@t"]);
    let set_setup = |cmd: &str| {
        std::fs::write(
            repo.join(".aere-agents/config.toml"),
            format!("[worktree]\nsetup = \"{cmd}\"\n"),
        )
        .unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-qm", "setup"]);
    };
    set_setup("echo one > ran.txt");
    let core = Core::new(
        Store::open(&dir.path().join("db.sqlite")).unwrap(),
        vec![Arc::new(FakeHarness)],
        CoreOptions {
            paths: Some(Paths::new(&home)),
            flush_interval: Duration::from_millis(20),
            worktrees_dir: dir.path().join("worktrees"),
            ..Default::default()
        },
    );
    let start = || async {
        let thread = new_thread(&core, &repo).await;
        core.handle(Request::SetThreadWorkspace {
            thread_id: thread.id.clone(),
            worktree: true,
            base: None,
        })
        .await
        .unwrap();
        core.handle(Request::SendMessage {
            thread_id: thread.id.clone(),
            text: "go".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
        thread.id
    };
    let ran = |id: &ThreadId| {
        let (thread, _, _, _) = thread_snapshot(&core, id);
        PathBuf::from(thread.cwd).join("ran.txt").exists()
    };

    // Denied: the agent starts without it.
    let first = start().await;
    let asked = answer_setup(&core, &first, DecisionKind::Deny).await;
    assert_eq!(asked, "echo one > ran.txt");
    wait_for(&core, &first, turn_done).await;
    assert!(!ran(&first));
    let (_, turns, _, _) = thread_snapshot(&core, &first);
    assert_eq!(turns[0].status, TurnStatus::Completed);

    // Allowed on another machine: it runs this once.
    let from_afar = start().await;
    let (yes, _) = setup_answer(&core, &from_afar, DecisionKind::AllowOnce).await;
    core.handle_device(yes, dir.path()).await.unwrap();
    wait_for(&core, &from_afar, turn_done).await;
    assert!(ran(&from_afar));

    // Allowed here: it runs, and runs again unasked.
    let second = start().await;
    answer_setup(&core, &second, DecisionKind::AllowOnce).await;
    wait_for(&core, &second, turn_done).await;
    assert!(ran(&second));
    let third = start().await;
    wait_for(&core, &third, turn_done).await;
    assert!(ran(&third));
    let (_, _, _, requests) = thread_snapshot(&core, &third);
    assert!(requests.is_empty(), "not asked again");

    // Another command: asked again; stopping ends the turn.
    set_setup("echo two > ran.txt");
    let fourth = start().await;
    assert_eq!(
        answer_setup(&core, &fourth, DecisionKind::DenyAndStop).await,
        "echo two > ran.txt"
    );
    wait_for(&core, &fourth, turn_done).await;
    assert!(!ran(&fourth));
    let (thread, turns, _, _) = thread_snapshot(&core, &fourth);
    assert_eq!(turns[0].status, TurnStatus::Interrupted);
    assert_eq!(thread.status, ThreadStatus::Idle);
}

/// Stopped, or cut off with the daemon, while it was asked about or ran: the
/// setup still comes before the agent's first prompt in its new worktree.
#[cfg(unix)]
#[tokio::test]
async fn a_setup_that_was_cut_short_still_comes_first() {
    for (runs, restarts) in [(false, false), (false, true), (true, false), (true, true)] {
        let what = format!("runs {runs}, restarts {restarts}");
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("home/private")).unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(repo.join(".aere-agents")).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["config", "user.name", "t"]);
        git(&repo, &["config", "user.email", "t@t"]);
        let go = dir.path().join("go");
        let setup = format!(
            "echo x >> began; while ! [ -e '{}' ]; do sleep 0.01; done; echo x >> ran",
            go.display()
        );
        let config = format!("[worktree]\nsetup = \"{setup}\"\n");
        std::fs::write(repo.join(".aere-agents/config.toml"), config).unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-qm", "setup"]);
        let start = || {
            let core = Core::new(
                Store::open(&dir.path().join("db.sqlite")).unwrap(),
                vec![Arc::new(FakeHarness)],
                CoreOptions {
                    paths: Some(Paths::new(dir.path().join("home"))),
                    flush_interval: Duration::from_millis(20),
                    worktrees_dir: dir.path().join("worktrees"),
                    ..Default::default()
                },
            );
            core.recover().unwrap();
            (core.spawn_projects(), core)
        };
        let (mut projects, mut core) = start();
        let id = new_thread(&core, &repo).await.id;
        let worktree = Request::SetThreadWorkspace {
            thread_id: id.clone(),
            worktree: true,
            base: None,
        };
        core.handle(worktree).await.unwrap();
        let send = || Request::SendMessage {
            thread_id: id.clone(),
            text: "go".into(),
            attachments: vec![],
        };
        core.handle(send()).await.unwrap();
        let cwd = || PathBuf::from(thread_snapshot(&core, &id).0.cwd);
        let has = |file: &str| {
            let text = std::fs::read_to_string(cwd().join(file)).unwrap_or_default();
            text.lines().count()
        };
        let file = |file: &'static str, lines| {
            let has = &has;
            async move {
                while has(file) < lines {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            }
        };
        let hung = Duration::from_secs(60);
        if runs {
            answer_setup(&core, &id, DecisionKind::AllowOnce).await;
            tokio::time::timeout(hung, file("began", 1)).await.unwrap();
        } else {
            setup_answer(&core, &id, DecisionKind::AllowOnce).await;
        }
        if restarts {
            core.stop_thread_actor(&id).await.unwrap();
            projects.abort();
            (projects, core) = start();
        } else {
            let stop = Request::Interrupt {
                thread_id: id.clone(),
            };
            core.handle(stop).await.unwrap();
            wait_for(&core, &id, turn_done).await;
            core.handle(send()).await.unwrap();
        }
        // After a restart the agent gets the same message again by itself.
        wait_for(&core, &id, |_, turns| turns.len() == 2).await;
        if !runs {
            answer_setup(&core, &id, DecisionKind::AllowOnce).await;
        }
        std::fs::write(&go, "").unwrap();
        wait_for(&core, &id, |_, turns| {
            turns.len() == 2 && turns[1].status.is_terminal()
        })
        .await;
        let (thread, turns, items, _) = thread_snapshot(&core, &id);
        assert_eq!(turns[1].status, TurnStatus::Completed, "{what}");
        let ran = std::fs::read_to_string(PathBuf::from(&thread.cwd).join("ran")).unwrap();
        assert_eq!(
            ran, "x\n",
            "{what}: the first one ended when it was stopped"
        );
        let is_going = |i: &Item| i.status == ItemStatus::InProgress;
        assert!(restarts || !items.iter().any(is_going), "{what}");

        // Once is enough.
        core.handle(send()).await.unwrap();
        wait_for(&core, &id, |_, turns| {
            turns.len() == 3 && turns[2].status.is_terminal()
        })
        .await;
        let ran = std::fs::read_to_string(PathBuf::from(&thread.cwd).join("ran")).unwrap();
        assert_eq!(ran, "x\n", "{what}");
        projects.abort();
    }
}

#[test]
fn ansi_codes_are_stripped() {
    assert_eq!(
        crate::strip_ansi("\u{1b}[1;32mname\u{1b}[0m = 1"),
        "name = 1"
    );
}

#[test]
fn agent_defaults_for_new_threads() {
    let mut config = loft_config::Config::default();
    config.harness.claude.default_model = "opus".into();
    config.harness.claude.default_effort = "high".into();
    config.harness.claude.default_permission_mode = Some("accept-edits".into());
    config
        .harness
        .claude
        .env
        .insert("ANTHROPIC_BASE_URL".into(), "http://proxy".into());
    let (model, mode, effort) = crate::thread_defaults(&config, &HarnessId::claude());
    assert_eq!(model.as_deref(), Some("opus"));
    assert_eq!(effort.as_deref(), Some("high"));
    assert_eq!(mode, Some(loft_protocol::PermissionMode::AcceptEdits));
    let (_, _, effort) = crate::thread_defaults(&config, &HarnessId(HarnessId::CODEX.into()));
    assert_eq!(effort, None, "auto");
    // One mode for all of them, but for the one that has its own.
    config.threads.start_in = "read-only".into();
    let mode = |agent: HarnessId| crate::thread_defaults(&config, &agent).1;
    let read_only = Some(loft_protocol::PermissionMode::ReadOnly);
    assert_eq!(mode(HarnessId(HarnessId::CODEX.into())), read_only);
    assert_eq!(mode(HarnessId("custom".into())), read_only);
    let own = Some(loft_protocol::PermissionMode::AcceptEdits);
    assert_eq!(mode(HarnessId::claude()), own);
    let base = std::collections::HashMap::from([("PATH".to_owned(), "/bin".to_owned())]);
    let env = crate::agent_env(&base, &config.harness.claude);
    assert_eq!(env["ANTHROPIC_BASE_URL"], "http://proxy");
    assert_eq!(env["PATH"], "/bin");
}

/// Agents' sessions name their thread and find `agent-device` first on
/// their PATH; the script it is runs `aere-agentsd device` on the home.
#[test]
fn agents_get_the_device_command_on_their_path() {
    let dir = tempfile::tempdir().unwrap();
    let bridge = McpBridge {
        exe: dir.path().join("aere-agentsd"),
        home: dir.path().join("home with 'quotes'"),
    };
    let thread = ThreadId("t-1".into());
    let sep = loft_config::PATH_SEPARATOR;
    let base = std::collections::HashMap::from([("PATH".to_owned(), "/bin".to_owned())]);
    let hcfg = loft_config::HarnessConfig::default();
    let env = crate::session_env(&base, &hcfg, Some(&bridge), &thread, None);
    let bin = bridge.bin_dir().to_string_lossy().into_owned();
    assert_eq!(env["PATH"], format!("{bin}{sep}/bin"));
    assert_eq!(env[THREAD_ENV], "t-1");
    // Without the bridge there is no command, but the thread is still named.
    let env = crate::session_env(&base, &hcfg, None, &thread, None);
    assert_eq!(env["PATH"], "/bin");
    assert_eq!(env[THREAD_ENV], "t-1");

    bridge.install_cli().unwrap();
    let script = bridge.bin_dir().join("agent-device");
    let text = std::fs::read_to_string(&script).unwrap();
    assert!(text.contains(" device \"$@\""), "{text}");
    #[cfg(unix)]
    {
        // The script runs the daemon's binary with the home and its words.
        loft_config::write_program(
            &bridge.exe,
            "#!/bin/sh\nfor a in \"$@\"; do echo \"[$a]\"; done\n",
        )
        .unwrap();
        // The same text, written so that it can be started at once.
        loft_config::write_program(&script, &text).unwrap();
        let out = std::process::Command::new(&script)
            .args(["tap", "ios:X", "1 2"])
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            format!(
                "[--home]\n[{}]\n[device]\n[tap]\n[ios:X]\n[1 2]\n",
                bridge.home.display()
            )
        );
    }
    #[cfg(windows)]
    assert!(bridge.bin_dir().join("agent-device.cmd").is_file());
}

#[tokio::test]
async fn search_finds_threads_by_their_messages() {
    let f = fixture();
    let thread = new_thread(&f.core, f._dir.path()).await;
    f.core
        .handle(Request::SendMessage {
            thread_id: thread.id.clone(),
            text: "Fix the \"Quoted\" 100%_bug\nplease".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_for(&f.core, &thread.id, turn_done).await;

    let search = |q: &str| {
        let core = f.core.clone();
        let q = q.to_owned();
        async move {
            match core
                .handle(Request::SearchThreads {
                    query: q,
                    limit: 10,
                })
                .await
                .unwrap()
            {
                Response::SearchHits { hits } => hits,
                other => panic!("{other:?}"),
            }
        }
    };
    // The user's message and the agent's echo both match.
    let hits = search("quoted").await;
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].thread_id, thread.id);
    assert!(hits[0].from_user);
    assert_eq!(hits[0].count, 2);
    assert_eq!(&hits[0].snippet[hits[0].start..hits[0].end], "Quoted");
    // Quotes, LIKE wildcards and newlines are matched literally.
    assert_eq!(search("\"quoted\" 100%_").await.len(), 1);
    assert_eq!(search("100%x").await.len(), 0);
    assert_eq!(search("bug\nplease").await.len(), 1);
    assert_eq!(search("nowhere").await.len(), 0);
}

#[tokio::test]
async fn spawned_threads_inherit_settings_and_report_back() {
    let f = fixture();
    let parent = new_thread(&f.core, f._dir.path()).await;
    f.core
        .handle(Request::SetPermissionMode {
            thread_id: parent.id.clone(),
            mode: Some(loft_protocol::PermissionMode::AcceptEdits),
            id: None,
            agent: None,
        })
        .await
        .unwrap();
    let spawn = |from: ThreadId, prompt: &str| {
        let core = f.core.clone();
        let prompt = prompt.to_owned();
        async move {
            core.handle(Request::SpawnThread {
                from,
                prompt,
                title: None,
                harness: None,
                model: None,
                effort: None,
                permission_mode: None,
                worktree: false,
                top_level: false,
                chat: false,
            })
            .await
        }
    };
    let Response::Thread { thread: child } =
        spawn(parent.id.clone(), "count the files").await.unwrap()
    else {
        panic!()
    };
    let link = child.parent.clone().unwrap();
    assert_eq!(link.thread_id, parent.id);
    assert_eq!(link.kind, loft_protocol::ForkKind::Spawned);
    assert_eq!(child.harness, parent.harness);
    assert_eq!(
        child.permission_mode,
        Some(loft_protocol::PermissionMode::AcceptEdits)
    );
    assert_eq!(child.cwd, parent.cwd);
    assert_eq!(child.title, "count the files");

    // It ran its prompt; the outcome carries the reply and who spawned it.
    wait_for(&f.core, &child.id, turn_done).await;
    let Response::Json { value } = f
        .core
        .handle(Request::ThreadOutcome {
            thread_id: child.id.clone(),
            from: None,
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(value["status"], "idle");
    assert_eq!(value["latest_reply"], "echo: count the files");
    assert_eq!(value["spawned_by"], parent.id.0.as_str());
    // And how its last turn went: timing, tokens and how full its context is.
    let last = &value["last_turn"];
    assert_eq!(last["status"], "completed");
    assert!(last["duration_s"].as_f64().is_some_and(|s| s >= 0.0));
    assert!(
        last["started_at"]
            .as_str()
            .is_some_and(|t| t.ends_with('Z'))
    );
    assert_eq!(last["tokens"]["input"], 10);
    assert_eq!(last["context"]["tokens"], 1234);
    assert_eq!(last["context"]["window"], 200_000);
    assert_eq!(last["context"]["percent_full"], 0.6);
    let Response::Text { text } = f
        .core
        .handle(Request::ReadThread {
            thread_id: child.id.clone(),
            detail: loft_protocol::ReadDetail::Full,
            from: None,
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    assert!(text.contains("### Turn 1 · "), "{text}");
    assert!(text.contains("context 1k of 200k"), "{text}");
    assert!(text.contains("## User · "), "{text}");

    // Spawning nests only so deep.
    let mut from = child.id.clone();
    for _ in 0..2 {
        let Response::Thread { thread } = spawn(from.clone(), "deeper").await.unwrap() else {
            panic!()
        };
        from = thread.id;
    }
    let err = spawn(from, "too deep").await.unwrap_err();
    assert!(err.message.contains("deeper"), "{}", err.message);
    assert!(spawn(parent.id.clone(), "  ").await.is_err());
}

#[tokio::test]
async fn chats_get_a_folder_of_their_own_in_one_project() {
    let f = fixture();
    let chat = || {
        let core = f.core.clone();
        async move {
            match core
                .handle(Request::CreateChat {
                    harness: HarnessId(HarnessId::FAKE.into()),
                    folder: None,
                    own_copy: false,
                })
                .await
                .unwrap()
            {
                Response::Thread { thread } => thread,
                other => panic!("{other:?}"),
            }
        }
    };
    let (a, b) = (chat().await, chat().await);
    assert_eq!(a.project_id, b.project_id);
    let project = f
        .core
        .with_store(|s| s.project(&a.project_id))
        .unwrap()
        .unwrap();
    assert_eq!(project.name, "Chats");
    assert_ne!(a.cwd, b.cwd);
    assert!(a.cwd.ends_with(a.id.as_str()), "{}", a.cwd);
    assert!(std::path::Path::new(&a.cwd).is_dir());
    // It's a thread like any other.
    f.core
        .handle(Request::SendMessage {
            thread_id: a.id.clone(),
            text: "hi".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_for(&f.core, &a.id, turn_done).await;
}

#[tokio::test]
async fn threads_can_be_spawned_as_a_chat() {
    let f = fixture();
    let caller = new_thread(&f.core, f._dir.path()).await;
    let Response::Thread { thread } = f
        .core
        .handle(Request::SpawnThread {
            from: caller.id.clone(),
            prompt: "look around".into(),
            title: None,
            harness: None,
            model: None,
            effort: None,
            permission_mode: None,
            worktree: false,
            top_level: false,
            chat: true,
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    // In a folder of its own, its own row in the sidebar.
    assert_ne!(thread.project_id, caller.project_id);
    assert!(thread.cwd.ends_with(thread.id.as_str()));
    let link = thread.parent.unwrap();
    assert!(link.detached);
    assert_eq!(link.thread_id, caller.id);
}

#[tokio::test]
async fn new_projects_are_fresh_git_repos() {
    let f = fixture();
    let parent = tempfile::tempdir().unwrap();
    let create = |name: &str| {
        let core = f.core.clone();
        let (parent, name) = (
            parent.path().to_string_lossy().into_owned(),
            name.to_owned(),
        );
        async move {
            core.handle(Request::CreateProject {
                parent: Some(parent),
                name,
                github: false,
            })
            .await
        }
    };
    let Response::Project { project } = create("Fresh Start").await.unwrap() else {
        panic!()
    };
    // Named as typed, in a folder named after it, with a README.
    assert_eq!(project.name, "Fresh Start");
    let root = std::path::Path::new(&project.root_path);
    assert_eq!(root.file_name().unwrap(), "fresh-start");
    assert!(root.join(".git").exists());
    assert!(root.join("README.md").exists());
    // The same name again gets a folder of its own.
    let Response::Project { project: again } = create("Fresh Start").await.unwrap() else {
        panic!()
    };
    assert!(
        again.root_path.ends_with("fresh-start-2"),
        "{}",
        again.root_path
    );
    assert!(create("  ").await.is_err());
}

#[tokio::test]
async fn removing_a_project_deletes_its_threads_not_its_files() {
    let f = fixture();
    let thread = new_thread(&f.core, f._dir.path()).await;
    let marker = f._dir.path().join("keep.txt");
    std::fs::write(&marker, "x").unwrap();
    f.core
        .handle(Request::SendMessage {
            thread_id: thread.id.clone(),
            text: "hi".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_for(&f.core, &thread.id, turn_done).await;
    let Response::Project { project } = f
        .core
        .handle(Request::RenameProject {
            project_id: thread.project_id.clone(),
            name: "  Renamed ".into(),
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(project.name, "Renamed");
    f.core
        .handle(Request::RemoveProject {
            project_id: thread.project_id.clone(),
        })
        .await
        .unwrap();
    let (projects, threads) = f
        .core
        .with_store(|s| Ok((s.projects()?, s.threads()?)))
        .unwrap();
    assert!(projects.is_empty());
    assert!(threads.is_empty());
    assert!(marker.exists());
    // It can come back.
    let again = new_thread(&f.core, f._dir.path()).await;
    assert_ne!(again.project_id, thread.project_id);
}

#[tokio::test]
async fn project_defaults_shape_new_threads() {
    let f = fixture();
    let first = new_thread(&f.core, f._dir.path()).await;
    f.core
        .handle(Request::SetProjectDefaults {
            project_id: first.project_id.clone(),
            defaults: loft_protocol::ProjectDefaults {
                agent: Some(HarnessId(HarnessId::FAKE.into())),
                model: Some("fast".into()),
                effort: Some("low".into()),
                worktree: Some(false),
                ..Default::default()
            },
        })
        .await
        .unwrap();
    // Seed live metadata so effort validation runs against the "fast" model.
    crate::lock(&f.core.models).insert(
        HarnessId::FAKE.into(),
        vec![loft_protocol::ModelInfo {
            id: "fast".into(),
            display_name: "Fast".into(),
            is_default: true,
            efforts: vec!["low".into()],
            ..loft_protocol::ModelInfo::default()
        }],
    );
    let Response::Thread { thread } = f
        .core
        .handle(Request::CreateThread {
            project_id: first.project_id.clone(),
            harness: HarnessId(HarnessId::FAKE.into()),
            title: None,
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(thread.model.as_deref(), Some("fast"));
    assert_eq!(thread.effort.as_deref(), Some("low"));
    assert_eq!(thread.workspace, ThreadWorkspace::Local);
}

#[tokio::test]
async fn settings_are_changed_and_themes_added() {
    let dir = tempfile::tempdir().unwrap();
    let paths = scratch_paths(dir.path());
    let config_file = paths.config_file();
    let core = Core::new(
        Store::open(&dir.path().join("db.sqlite")).unwrap(),
        vec![Arc::new(FakeHarness)],
        CoreOptions {
            paths: Some(paths),
            ..Default::default()
        },
    );
    let call = |req: Request| {
        let core = core.clone();
        async move { core.handle(req).await }
    };
    call(Request::ChangeSetting {
        key: "ui.theme".into(),
        value: serde_json::json!("dark"),
    })
    .await
    .unwrap();
    call(Request::ChangeSetting {
        key: "harness.codex.default_model".into(),
        value: serde_json::json!("gpt-6"),
    })
    .await
    .unwrap();
    let text = std::fs::read_to_string(&config_file).unwrap();
    assert!(text.contains("theme = \"dark\""), "{text}");
    assert!(text.contains("default_model = \"gpt-6\""), "{text}");
    // Unknown keys and wrong values are refused.
    for (key, value) in [
        ("ui.nope", serde_json::json!(1)),
        ("ui.theme", serde_json::json!("purple")),
        ("ui.palette", serde_json::json!("custom:missing")),
    ] {
        assert!(
            call(Request::ChangeSetting {
                key: key.into(),
                value,
            })
            .await
            .is_err()
        );
    }
    // A theme, saved and switched to.
    let theme = r##"name = "Ember"
[dark]
background = "#1a1110"
foreground = "#f5e6e0"
accent = "#ff7a45"
[light]
background = "#fffaf7"
foreground = "#2a1a14"
accent = "#d9480f"
"##;
    call(Request::SaveTheme {
        toml: theme.into(),
        select: true,
        id: None,
    })
    .await
    .unwrap();
    assert!(dir.path().join("themes/ember.toml").exists());
    // Under a given id: only a plain name, never a path.
    call(Request::SaveTheme {
        toml: theme.into(),
        select: false,
        id: Some("custom:ember-2".into()),
    })
    .await
    .unwrap();
    assert!(dir.path().join("themes/ember-2.toml").exists());
    call(Request::DeleteTheme {
        id: "custom:ember-2".into(),
    })
    .await
    .unwrap();
    assert!(!dir.path().join("themes/ember-2.toml").exists());
    for id in ["custom:../ember", "custom:a/b", "custom:", "../../x"] {
        assert!(
            call(Request::SaveTheme {
                toml: theme.into(),
                select: false,
                id: Some(id.into()),
            })
            .await
            .is_err(),
            "{id}"
        );
    }
    let text = std::fs::read_to_string(&config_file).unwrap();
    assert!(text.contains("palette = \"custom:ember\""), "{text}");
    assert!(
        call(Request::SaveTheme {
            toml: theme.replace("#ff7a45", "orange"),
            select: false,
            id: None,
        })
        .await
        .is_err()
    );
    // Reading them back.
    let Response::Json { value } = call(Request::GetSettings).await.unwrap() else {
        panic!()
    };
    assert_eq!(value["current"]["ui"]["theme"], "dark");
    assert_eq!(value["themes"]["custom"][0]["id"], "custom:ember");
}

#[tokio::test]
async fn expired_archived_threads_are_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = loft_config::Config::default();
    config.threads.delete_archived_after_days = 7;
    let core = Core::new(
        Store::open(&dir.path().join("db.sqlite")).unwrap(),
        vec![Arc::new(FakeHarness)],
        CoreOptions {
            flush_interval: Duration::from_millis(20),
            attachments_dir: dir.path().join("attachments"),
            config,
            ..Default::default()
        },
    );
    let project_dir = dir.path().join("project");
    std::fs::create_dir_all(&project_dir).unwrap();
    let old = new_thread(&core, &project_dir).await;
    let recent = new_thread(&core, &project_dir).await;
    let active = new_thread(&core, &project_dir).await;
    let images = dir.path().join("attachments").join(old.id.as_str());
    std::fs::create_dir_all(&images).unwrap();
    std::fs::write(images.join("a.png"), b"png").unwrap();
    for t in [&old, &recent] {
        core.handle(Request::ArchiveThread {
            thread_id: t.id.clone(),
            force: false,
        })
        .await
        .unwrap();
    }
    // `old` was archived eight days ago; `active` was last touched then.
    let eight_days = 8 * 24 * 60 * 60 * 1000;
    for id in [&old.id, &active.id] {
        let mut t = core.load_thread(id).unwrap();
        t.updated_at_ms -= eight_days;
        core.commit(vec![Event::ThreadUpdated { thread: t }])
            .unwrap();
    }

    assert_eq!(core.delete_expired_archived().await, 1);
    let left: Vec<ThreadId> = core
        .with_store(|s| s.threads())
        .unwrap()
        .into_iter()
        .map(|t| t.id)
        .collect();
    assert!(!left.contains(&old.id));
    assert!(left.contains(&recent.id) && left.contains(&active.id));
    assert!(!images.exists(), "its attachments went too");

    // 0 = never.
    let mut t = core.load_thread(&recent.id).unwrap();
    t.updated_at_ms -= eight_days;
    core.commit(vec![Event::ThreadUpdated { thread: t }])
        .unwrap();
    core.config
        .write()
        .unwrap()
        .threads
        .delete_archived_after_days = 0;
    assert_eq!(core.delete_expired_archived().await, 0);
}

fn views(items: &[Item]) -> Vec<&Item> {
    items
        .iter()
        .filter(|i| matches!(&i.body, ItemBody::ToolCall { tool, .. } if loft_view::is_tool(tool)))
        .collect()
}

#[tokio::test]
async fn a_view_written_slowly_is_kept_whole() {
    let f = fixture();
    let thread = new_thread(&f.core, f._dir.path()).await;
    let mut bus = f.core.subscribe();
    f.core
        .handle(Request::SendMessage {
            thread_id: thread.id.clone(),
            text: "ui:stream:approach".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_for(&f.core, &thread.id, turn_done).await;

    let (_, _, items, _) = thread_snapshot(&f.core, &thread.id);
    let shown = views(&items);
    assert_eq!(shown.len(), 1);
    let ItemBody::ToolCall {
        input, is_error, ..
    } = &shown[0].body
    else {
        panic!()
    };
    // As the agent finished it: all of the page, nothing marking it partial.
    assert_eq!(*input, loft_view::samples::get("approach").unwrap());
    assert!(!is_error && shown[0].status == ItemStatus::Completed);
    // What was half-written never went to the log: the item was recorded
    // when it started, when its input was whole, and when it finished.
    let mut records = 0;
    while let Ok(msg) = bus.try_recv() {
        if let BusMsg::Event(env) = msg
            && matches!(&env.event, loft_protocol::Event::ItemUpserted { item } if item.id == shown[0].id)
        {
            records += 1;
        }
    }
    assert_eq!(records, 3);
}

#[tokio::test]
async fn a_view_the_harness_never_reported_gets_an_item() {
    let f = fixture();
    let thread = new_thread(&f.core, f._dir.path()).await;
    // The bridge's word is all there is (the call ran inside another tool).
    let shown = f
        .core
        .handle(Request::ShowView {
            thread_id: thread.id.clone(),
            title: Some("Sizes".into()),
            html: "<p>hello</p>".into(),
        })
        .await
        .unwrap();
    let Response::Json { value } = shown else {
        panic!()
    };
    let (_, _, items, _) = thread_snapshot(&f.core, &thread.id);
    let made = views(&items);
    assert_eq!(made.len(), 1);
    assert_eq!(value["item_id"], made[0].id.0);
    assert!(
        matches!(&made[0].body, ItemBody::ToolCall { input, output, .. }
        if input["html"] == "<p>hello</p>" && input["title"] == "Sizes" && output.is_some())
    );
    assert_eq!(made[0].status, ItemStatus::Completed);
    // No browser here to load it in: the agent is told it wasn't checked.
    assert_eq!(value["problems"], serde_json::json!([]));
    assert!(value["unchecked"].is_string(), "{value}");

    // A page the tool wouldn't take is turned down before anything is made.
    let refused = f
        .core
        .handle(Request::ShowView {
            thread_id: thread.id.clone(),
            title: None,
            html: "   ".into(),
        })
        .await
        .unwrap_err();
    assert!(refused.message.contains("empty"), "{}", refused.message);
    let (_, _, items, _) = thread_snapshot(&f.core, &thread.id);
    assert_eq!(views(&items).len(), 1);

    // Its page can't be opened for something that isn't a view.
    let not_a_view = f
        .core
        .handle(Request::ViewOpen {
            thread_id: thread.id.clone(),
            item_id: loft_protocol::ItemId::new(),
            width: 600,
            scale: 1.0,
            theme: Default::default(),
        })
        .await
        .unwrap_err();
    assert_eq!(not_a_view.code, loft_protocol::ErrorCode::NotFound);
}

#[tokio::test]
async fn a_message_after_idle_compacts_first() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = loft_config::Config::default();
    config.threads.compact_when_idle = true;
    // Any pause counts as idle; the fake agent reports 1,234 tokens.
    config.threads.compact_idle_minutes = 0;
    config.threads.compact_min_tokens = 1_000;
    let core = Core::new(
        Store::open(&dir.path().join("db.sqlite")).unwrap(),
        vec![Arc::new(FakeHarness)],
        CoreOptions {
            flush_interval: Duration::from_millis(20),
            config,
            ..Default::default()
        },
    );
    let thread = new_thread(&core, dir.path()).await;
    let send = |text: &str| Request::SendMessage {
        thread_id: thread.id.clone(),
        text: text.into(),
        attachments: vec![],
    };
    // A first message: nothing to compact yet.
    core.handle(send("first")).await.unwrap();
    wait_for(&core, &thread.id, turn_done).await;
    core.handle(send("second")).await.unwrap();
    wait_for(&core, &thread.id, |_, turns| {
        turns.len() == 2 && turns[1].status.is_terminal()
    })
    .await;
    let (_, turns, items, _) = thread_snapshot(&core, &thread.id);
    assert_eq!(turns[1].status, TurnStatus::Completed);
    let said: Vec<String> = items
        .iter()
        .filter(|i| i.turn_id.as_ref() == Some(&turns[1].id))
        .filter_map(|i| match &i.body {
            ItemBody::UserMessage { text, .. } => Some(format!("user: {text}")),
            ItemBody::Notice { text, .. } => Some(format!("notice: {text}")),
            ItemBody::AssistantMessage { text } => Some(format!("agent: {text}")),
            _ => None,
        })
        .collect();
    // The agent compacted, then got the message, all in one turn.
    assert_eq!(said.len(), 4, "{said:?}");
    assert_eq!(said[0], "user: second");
    assert!(said[1].starts_with("notice: Compacting first: idle for 0 min, 1K tokens"));
    assert_eq!(said[2], "agent: echo: /compact");
    assert_eq!(said[3], "agent: echo: second");
    // The first turn had nothing before it to compact.
    assert!(
        !items
            .iter()
            .any(|i| i.turn_id.as_ref() == Some(&turns[0].id)
                && matches!(&i.body, ItemBody::Notice { .. }))
    );
    // Asking for a compaction yourself doesn't get one ahead of it.
    core.handle(send("/compact")).await.unwrap();
    wait_for(&core, &thread.id, |_, turns| {
        turns.len() == 3 && turns[2].status.is_terminal()
    })
    .await;
    let (_, turns, items, _) = thread_snapshot(&core, &thread.id);
    let replies: Vec<&str> = items
        .iter()
        .filter(|i| i.turn_id.as_ref() == Some(&turns[2].id))
        .filter_map(|i| match &i.body {
            ItemBody::AssistantMessage { text } => Some(text.as_str()),
            ItemBody::Notice { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(replies, ["echo: /compact"]);
}

/// Stop was pressed as the compaction ended, before the agent heard of it.
#[tokio::test]
async fn stop_in_a_compaction_holds_the_message_too() {
    use loft_harness::{HarnessEvent, SessionCommand};
    let dir = tempfile::tempdir().unwrap();
    let mut config = loft_config::Config::default();
    config.threads.compact_when_idle = true;
    config.threads.compact_idle_minutes = 0;
    config.threads.compact_min_tokens = 1_000;
    let (tx, mut sessions) = tokio::sync::mpsc::unbounded_channel();
    let core = Core::new(
        Store::open(&dir.path().join("db.sqlite")).unwrap(),
        vec![Arc::new(HandedHarness(tx))],
        CoreOptions {
            config,
            ..Default::default()
        },
    );
    let id = new_thread(&core, dir.path()).await.id;
    let send = |text: &str| Request::SendMessage {
        thread_id: id.clone(),
        text: text.into(),
        attachments: vec![],
    };
    let ended = || HarnessEvent::TurnCompleted {
        status: TurnStatus::Completed,
        usage: None,
        error: None,
    };
    core.handle(send("first")).await.unwrap();
    let mut ends = sessions.recv().await.unwrap();
    ends.emit(HarnessEvent::SessionReady {
        models: vec![],
        native_session_id: "s".into(),
        model: None,
        slash_commands: vec![],
    });
    ends.emit(HarnessEvent::TurnStarted);
    ends.emit(HarnessEvent::ContextUsed(loft_protocol::ContextUse {
        tokens: 1_234,
        window: None,
    }));
    ends.emit(ended());
    wait_for(&core, &id, turn_done).await;

    core.handle(send("second")).await.unwrap();
    let mut told = Vec::new();
    while !matches!(told.last(), Some(text) if text == "/compact") {
        if let SessionCommand::StartTurn(turn) = ends.commands.recv().await.unwrap() {
            told.push(turn.text);
        }
    }
    let stop = Request::Interrupt {
        thread_id: id.clone(),
    };
    core.handle(stop).await.unwrap();
    ends.emit(ended());
    wait_for(&core, &id, |_, turns| {
        turns.len() == 2 && turns[1].status == TurnStatus::Interrupted
    })
    .await;
    while let Ok(command) = ends.commands.try_recv() {
        assert!(!matches!(command, SessionCommand::StartTurn(_)));
    }
    // The next one goes out as ever.
    core.handle(send("third")).await.unwrap();
    while told.last().is_none_or(|text| text != "third") {
        if let SessionCommand::StartTurn(turn) = ends.commands.recv().await.unwrap() {
            told.push(turn.text);
            ends.emit(ended());
        }
    }
    wait_for(&core, &id, |_, turns| {
        turns.len() == 3 && turns[2].status == TurnStatus::Completed
    })
    .await;
}

/// Subagents launched in the background stay "in progress" from their
/// launch until they finish: through the end of the turn, and between
/// their steps, when nothing of theirs is running.
#[tokio::test]
async fn a_background_subagent_is_open_until_it_finishes() {
    let f = fixture();
    let thread = new_thread(&f.core, f._dir.path()).await;
    let mut bus = f.core.subscribe();
    f.core
        .handle(Request::SendMessage {
            thread_id: thread.id.clone(),
            text: "bgagents quick".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_for(&f.core, &thread.id, turn_done).await;

    let agents = |items: &[Item]| -> Vec<Item> {
        items
            .iter()
            .filter(|i| {
                matches!(&i.body, ItemBody::ToolCall { tool_kind, .. }
                    if *tool_kind == loft_protocol::ToolKind::Subagent)
            })
            .cloned()
            .collect()
    };
    let (thread_now, turns, items, _) = thread_snapshot(&f.core, &thread.id);
    assert_eq!(turns[0].status, TurnStatus::Completed);
    assert_eq!(thread_now.waiting_on.len(), 3);
    let launched = agents(&items);
    assert_eq!(launched.len(), 3);
    for agent in &launched {
        assert_eq!(agent.status, ItemStatus::InProgress, "{agent:?}");
        assert!(
            matches!(&agent.body, ItemBody::ToolCall { output: Some(out), .. }
            if out.starts_with("Async agent launched"))
        );
    }

    // The turn is over, but an update would take the agents down with the
    // daemon: it waits for them.
    assert!(f.core.is_busy());
    wait_for(&f.core, &thread.id, |t, _| t.waiting_on.is_empty()).await;
    assert!(!f.core.is_busy());
    let (_, _, items, _) = thread_snapshot(&f.core, &thread.id);
    for agent in agents(&items) {
        assert_eq!(agent.status, ItemStatus::Completed);
        let steps: Vec<&Item> = items
            .iter()
            .filter(|i| i.parent_id.as_ref() == Some(&agent.id))
            .collect();
        assert!(steps.len() >= 3, "{steps:?}");
        assert!(steps.iter().all(|s| s.status == ItemStatus::Completed));
    }
    // Never "done" and then at work again.
    let mut ended: std::collections::HashSet<ItemId> = Default::default();
    while let Ok(msg) = bus.try_recv() {
        if let BusMsg::Event(env) = msg
            && let Event::ItemUpserted { item } = &env.event
            && launched.iter().any(|a| a.id == item.id)
        {
            assert!(!ended.contains(&item.id), "reopened: {item:?}");
            if item.status != ItemStatus::InProgress {
                ended.insert(item.id.clone());
            }
        }
    }
    assert_eq!(ended.len(), 3);
}

/// A subagent that finished (or was stopped) and is sent a message works
/// again: its item, from an earlier turn, is in progress until it ends anew.
#[tokio::test]
async fn a_subagent_sent_a_message_after_it_ended_works_again() {
    let f = fixture();
    let thread = new_thread(&f.core, f._dir.path()).await;
    let send = |text: &str| {
        f.core.handle(Request::SendMessage {
            thread_id: thread.id.clone(),
            text: text.into(),
            attachments: vec![],
        })
    };
    send("bgagents quick").await.unwrap();
    wait_for(&f.core, &thread.id, |t, turns| {
        t.waiting_on.is_empty() && turns.len() == 1 && turn_done(t, turns)
    })
    .await;
    let (_, _, items, _) = thread_snapshot(&f.core, &thread.id);
    let first = items
        .iter()
        .find(
            |i| matches!(&i.body, ItemBody::ToolCall { title, .. } if title == "Audit the daemon"),
        )
        .cloned()
        .unwrap();
    assert_eq!(first.status, ItemStatus::Completed);

    let mut bus = f.core.subscribe();
    send("bgresume").await.unwrap();
    wait_for(&f.core, &thread.id, |t, turns| {
        turns.len() == 2 && turn_done(t, turns)
    })
    .await;
    let mut seen = Vec::new();
    while let Ok(msg) = bus.try_recv() {
        if let BusMsg::Event(env) = msg
            && let Event::ItemUpserted { item } = &env.event
            && item.id == first.id
        {
            seen.push(item.status);
        }
    }
    assert_eq!(seen, [ItemStatus::InProgress, ItemStatus::Completed]);
    let (_, _, items, _) = thread_snapshot(&f.core, &thread.id);
    assert!(items.iter().any(|i| i.parent_id.as_ref() == Some(&first.id)
        && matches!(&i.body, ItemBody::AssistantMessage { text } if text.starts_with("Again"))));
}

/// A session that goes away takes its background subagents with it.
#[tokio::test]
async fn a_background_subagent_ends_with_its_session() {
    let f = fixture();
    let thread = new_thread(&f.core, f._dir.path()).await;
    f.core
        .handle(Request::SendMessage {
            thread_id: thread.id.clone(),
            text: "bgagents".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_for(&f.core, &thread.id, turn_done).await;
    // A setting the running session can't take live: it restarts.
    f.core
        .handle(Request::SetEffort {
            thread_id: thread.id.clone(),
            effort: Some("high".into()),
            agent: None,
        })
        .await
        .unwrap();
    wait_for(&f.core, &thread.id, |t, _| t.waiting_on.is_empty()).await;
    let (_, _, items, _) = thread_snapshot(&f.core, &thread.id);
    let open: Vec<&Item> = items
        .iter()
        .filter(|i| i.status == ItemStatus::InProgress)
        .collect();
    assert!(open.is_empty(), "{open:?}");
    assert!(items.iter().any(|i| i.status == ItemStatus::Declined
        && matches!(&i.body, ItemBody::ToolCall { tool_kind, .. }
            if *tool_kind == loft_protocol::ToolKind::Subagent)));
}

fn automation_of(core: &Core, id: &loft_protocol::AutomationId) -> loft_protocol::Automation {
    core.with_store(|s| s.automation(id)).unwrap().unwrap()
}

#[tokio::test]
async fn automations_start_threads_on_schedule() {
    use loft_protocol::{AutomationSpec, Schedule};
    let f = fixture();
    let project = new_thread(&f.core, f._dir.path()).await.project_id;
    let spec = |schedule: Schedule| AutomationSpec {
        name: "Nightly check".into(),
        prompt: "check the build".into(),
        project_id: project.clone(),
        schedule,
        enabled: true,
        harness: Some(HarnessId(HarnessId::FAKE.into())),
        model: None,
        effort: None,
        permission_mode: Some(PermissionMode::FullAccess),
        worktree: false,
        reuse_thread: false,
    };
    let save = |spec: AutomationSpec| {
        f.core.handle(Request::SaveAutomation {
            id: None,
            spec,
            from: None,
        })
    };

    // Checked before it is kept.
    let mut empty = spec(Schedule::Interval { minutes: 5 });
    empty.prompt = "  ".into();
    assert!(save(empty).await.is_err());
    assert!(
        save(spec(Schedule::Cron {
            expr: "0 25 * * *".into()
        }))
        .await
        .is_err()
    );

    let before = now_ms();
    let Response::Automation { automation: a } =
        save(spec(Schedule::Interval { minutes: 5 })).await.unwrap()
    else {
        panic!()
    };
    let next = a.next_run_at_ms.unwrap();
    assert!(next >= before + 5 * 60_000 && next <= now_ms() + 5 * 60_000);
    let Snapshot::Workspace { automations, .. } = f.core.snapshot(&Topic::Workspace).unwrap()
    else {
        panic!()
    };
    assert_eq!(automations, vec![a.clone()]);

    // Run now: a thread of its own, named after it, sent its prompt.
    let Response::Thread { thread } = f
        .core
        .handle(Request::RunAutomation { id: a.id.clone() })
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(thread.automation_id.as_ref(), Some(&a.id));
    assert_eq!(thread.title, "Nightly check");
    assert_eq!(thread.permission_mode, Some(PermissionMode::FullAccess));
    wait_for(&f.core, &thread.id, turn_done).await;
    let (_, _, items, _) = thread_snapshot(&f.core, &thread.id);
    assert!(
        matches!(&items[1].body, ItemBody::AssistantMessage { text } if text == "echo: check the build")
    );
    let ran = automation_of(&f.core, &a.id);
    assert_eq!(ran.last_thread_id.as_ref(), Some(&thread.id));
    assert_eq!(
        ran.next_run_at_ms,
        Some(next),
        "run now leaves the schedule"
    );

    // Due (as after a night with the Mac shut): the scheduler runs it once.
    let mut due = ran.clone();
    due.next_run_at_ms = Some(now_ms() - 3 * 60 * 60_000);
    f.core
        .commit(vec![Event::AutomationUpdated { automation: due }])
        .unwrap();
    let upcoming = f.core.run_due().await.unwrap();
    assert!(upcoming > now_ms() + 4 * 60_000);
    let mut second = None;
    for _ in 0..300 {
        let a = automation_of(&f.core, &a.id);
        if a.last_thread_id.as_ref().is_some_and(|t| t != &thread.id) {
            second = a.last_thread_id;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let second = second.expect("a second run");
    wait_for(&f.core, &second, turn_done).await;
    // Not due again until its next time.
    f.core.run_due().await;
    let runs = f
        .core
        .with_store(|s| s.threads())
        .unwrap()
        .into_iter()
        .filter(|t| t.automation_id.as_ref() == Some(&a.id))
        .count();
    assert_eq!(runs, 2);

    // Paused: no next run; resumed: one again.
    f.core
        .handle(Request::SetAutomationEnabled {
            id: a.id.clone(),
            enabled: false,
        })
        .await
        .unwrap();
    assert_eq!(automation_of(&f.core, &a.id).next_run_at_ms, None);
    f.core
        .handle(Request::SetAutomationEnabled {
            id: a.id.clone(),
            enabled: true,
        })
        .await
        .unwrap();
    assert!(automation_of(&f.core, &a.id).next_run_at_ms.is_some());

    // A one-off pauses itself once it has run.
    let Response::Automation { automation: once } = save(spec(Schedule::Once {
        at_ms: now_ms() + 60_000,
    }))
    .await
    .unwrap() else {
        panic!()
    };
    let mut due = once.clone();
    due.next_run_at_ms = Some(now_ms() - 1);
    f.core
        .commit(vec![Event::AutomationUpdated { automation: due }])
        .unwrap();
    f.core.run_due().await;
    let once = automation_of(&f.core, &once.id);
    assert!(!once.spec.enabled && once.next_run_at_ms.is_none());
    for _ in 0..300 {
        if automation_of(&f.core, &once.id).last_thread_id.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // Deleted with its project (its runs' threads too).
    f.core
        .handle(Request::DeleteAutomation { id: a.id.clone() })
        .await
        .unwrap();
    assert!(
        f.core
            .with_store(|s| s.automation(&a.id))
            .unwrap()
            .is_none()
    );
    f.core
        .handle(Request::RemoveProject {
            project_id: project.clone(),
        })
        .await
        .unwrap();
    assert!(f.core.with_store(|s| s.automations()).unwrap().is_empty());
}

fn queue_of(core: &Core, id: &ThreadId) -> Vec<loft_protocol::QueuedMessage> {
    match core.snapshot(&Topic::Thread(id.clone())).unwrap() {
        Snapshot::Thread { queue, .. } => queue,
        _ => panic!(),
    }
}

fn user_messages(core: &Core, id: &ThreadId) -> Vec<String> {
    let (_, _, items, _) = thread_snapshot(core, id);
    items
        .iter()
        .filter_map(|i| match &i.body {
            ItemBody::UserMessage { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

async fn enqueue(core: &Arc<Core>, id: &ThreadId, text: &str) {
    core.handle(Request::Enqueue {
        thread_id: id.clone(),
        text: text.into(),
        attachments: vec![],
        answers: None,
        reply: None,
    })
    .await
    .unwrap();
}

/// Only what is sent from the box takes the draft with it.
#[tokio::test]
async fn what_is_typed_stays_the_draft_when_a_queued_message_goes() {
    let f = fixture();
    let thread = new_thread(&f.core, f._dir.path()).await;
    let types = async |text: &str| {
        let types = Request::SetDraft {
            thread_id: thread.id.clone(),
            text: text.into(),
        };
        f.core.handle(types).await.unwrap();
    };
    let draft = || thread_snapshot(&f.core, &thread.id).0.draft;
    types("slow one two three four five six").await;
    enqueue(&f.core, &thread.id, "slow one two three four five six").await;
    assert_eq!(draft(), None);
    enqueue(&f.core, &thread.id, "second").await;
    types("typed since").await;
    wait_for(&f.core, &thread.id, |_, turns| {
        turns.len() == 2
            && turns
                .iter()
                .all(|turn| turn.status == TurnStatus::Completed)
    })
    .await;
    assert_eq!(draft().as_deref(), Some("typed since"));
}

#[tokio::test]
async fn queued_messages_go_one_per_completed_turn_in_their_order() {
    let f = fixture();
    let thread = new_thread(&f.core, f._dir.path()).await;
    // Nothing running and nothing ahead: it is simply sent.
    enqueue(&f.core, &thread.id, "slow one two three four five six").await;
    assert!(queue_of(&f.core, &thread.id).is_empty());
    enqueue(&f.core, &thread.id, "second").await;
    enqueue(&f.core, &thread.id, "third").await;
    enqueue(&f.core, &thread.id, "dropped").await;
    let queue = queue_of(&f.core, &thread.id);
    let texts: Vec<&str> = queue.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(texts, ["second", "third", "dropped"]);
    // Reordered and taken out by id.
    f.core
        .handle(Request::MoveQueued {
            thread_id: thread.id.clone(),
            id: queue[1].id,
            to: queue[0].id,
        })
        .await
        .unwrap();
    f.core
        .handle(Request::Dequeue {
            thread_id: thread.id.clone(),
            id: queue[2].id,
        })
        .await
        .unwrap();
    let texts: Vec<String> = queue_of(&f.core, &thread.id)
        .into_iter()
        .map(|m| m.text)
        .collect();
    assert_eq!(texts, ["third", "second"]);

    wait_for(&f.core, &thread.id, |_, turns| {
        turns.len() == 3 && turns[2].status.is_terminal()
    })
    .await;
    assert_eq!(
        user_messages(&f.core, &thread.id),
        ["slow one two three four five six", "third", "second"]
    );
    assert!(queue_of(&f.core, &thread.id).is_empty());
}

/// A phone or another machine shows only what the person wrote.
#[tokio::test]
async fn what_an_agent_left_in_line_is_not_a_devices_to_send() {
    let f = fixture();
    let thread = new_thread(&f.core, f._dir.path()).await;
    let waits = |id, from| QueuedMessage {
        id,
        text: "Push it".into(),
        attachments: vec![],
        queued_at_ms: 1,
        from,
        most: None,
        is_held: false,
    };
    // In a plain chat, what goes on with an agent's work names nobody.
    let goes_on = QueuedMessage {
        most: Some(crate::agent_limits::writer(&thread)),
        ..waits(3, None)
    };
    let queue = vec![
        waits(1, Some(MessageFrom::Coordinator)),
        waits(2, None),
        goes_on,
    ];
    let thread_id = thread.id.clone();
    let queued = Event::QueueUpdated { thread_id, queue };
    f.core.commit(vec![queued]).unwrap();
    let send = |id| Request::SendQueued {
        thread_id: thread.id.clone(),
        id,
    };
    let remove = |id| Request::Dequeue {
        thread_id: thread.id.clone(),
        id,
    };
    for request in [send(1), remove(1), send(3), remove(3)] {
        let no = f.core.handle_device(request, f._dir.path()).await;
        assert_eq!(no.unwrap_err().code, ErrorCode::Forbidden);
    }
    let theirs = f.core.handle_device(remove(2), f._dir.path()).await;
    theirs.unwrap();
    let left: Vec<u64> = queue_of(&f.core, &thread.id).iter().map(|m| m.id).collect();
    assert_eq!(left, [1, 3]);
}

#[tokio::test]
async fn a_failed_turn_holds_the_queue_and_a_restart_keeps_it() {
    let f = fixture();
    let thread = new_thread(&f.core, f._dir.path()).await;
    f.core
        .handle(Request::SendMessage {
            thread_id: thread.id.clone(),
            text: "slow and then fail".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    enqueue(&f.core, &thread.id, "after that one").await;
    enqueue(&f.core, &thread.id, "and then this").await;
    wait_for(&f.core, &thread.id, turn_done).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    let (_, turns, _, _) = thread_snapshot(&f.core, &thread.id);
    assert_eq!(turns.len(), 1, "nothing was sent after a failed turn");
    assert_eq!(turns[0].status, TurnStatus::Failed);
    assert_eq!(queue_of(&f.core, &thread.id).len(), 2);

    // The daemon restarts: the queue is still there, and still waits.
    let core2 = Core::new(
        Store::open(&f.db).unwrap(),
        vec![Arc::new(FakeHarness)],
        CoreOptions {
            flush_interval: Duration::from_millis(20),
            secrets_dir: f._dir.path().join("secrets"),
            ..Default::default()
        },
    );
    core2.recover().unwrap();
    let queue = queue_of(&core2, &thread.id);
    assert_eq!(queue.len(), 2);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(thread_snapshot(&core2, &thread.id).1.len(), 1);

    // Sent by hand, the first starts a turn, and the rest follow it.
    core2
        .handle(Request::SendQueued {
            thread_id: thread.id.clone(),
            id: queue[0].id,
        })
        .await
        .unwrap();
    wait_for(&core2, &thread.id, |_, turns| {
        turns.len() == 3 && turns[2].status.is_terminal()
    })
    .await;
    assert_eq!(
        user_messages(&core2, &thread.id),
        ["slow and then fail", "after that one", "and then this"]
    );
    assert!(queue_of(&core2, &thread.id).is_empty());
}

#[tokio::test]
async fn a_queued_message_can_go_into_the_running_turn() {
    let f = fixture();
    let thread = new_thread(&f.core, f._dir.path()).await;
    enqueue(&f.core, &thread.id, "slow one two three four five six").await;
    enqueue(&f.core, &thread.id, "now, please").await;
    enqueue(&f.core, &thread.id, "later").await;
    let queue = queue_of(&f.core, &thread.id);
    tokio::time::sleep(Duration::from_millis(200)).await;
    f.core
        .handle(Request::SendQueued {
            thread_id: thread.id.clone(),
            id: queue[0].id,
        })
        .await
        .unwrap();
    let left: Vec<String> = queue_of(&f.core, &thread.id)
        .into_iter()
        .map(|m| m.text)
        .collect();
    assert_eq!(left, ["later"]);
    // Gone by now: asking again says so.
    let err = f
        .core
        .handle(Request::SendQueued {
            thread_id: thread.id.clone(),
            id: queue[0].id,
        })
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
    wait_for(&f.core, &thread.id, |_, turns| {
        turns.len() == 2 && turns[1].status.is_terminal()
    })
    .await;
    // The steered one joined the first turn; the other got its own.
    let (_, turns, items, _) = thread_snapshot(&f.core, &thread.id);
    let turn_of = |text: &str| {
        items
            .iter()
            .find(|i| matches!(&i.body, ItemBody::UserMessage { text: t, .. } if t == text))
            .and_then(|i| i.turn_id.clone())
    };
    assert_eq!(turn_of("now, please"), Some(turns[0].id.clone()));
    assert_eq!(turn_of("later"), Some(turns[1].id.clone()));
}

#[tokio::test]
async fn a_limit_stop_shows_on_the_thread_and_carries_on_at_the_reset() {
    let f = fixture();
    let thread = new_thread(&f.core, f._dir.path()).await;
    let resume = |on: bool| {
        f.core.handle(Request::ResumeAtReset {
            thread_id: thread.id.clone(),
            on,
        })
    };
    // Not stopped by a limit: nothing to carry on from.
    assert_eq!(resume(true).await.unwrap_err().code, ErrorCode::Conflict);

    let before = now_ms();
    f.core
        .handle(Request::SendMessage {
            thread_id: thread.id.clone(),
            text: "do the work limit:3600".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    enqueue(&f.core, &thread.id, "then this").await;
    wait_for(&f.core, &thread.id, turn_done).await;
    let (now, turns, _, _) = thread_snapshot(&f.core, &thread.id);
    assert_eq!(turns[0].status, TurnStatus::Failed);
    let limit = now.limit.expect("the thread says a limit stopped it");
    let resets = limit.resets_at_ms.unwrap();
    assert!((before + 3_600_000..=now_ms() + 3_600_000).contains(&resets));
    assert!(!limit.resume, "off unless asked for");

    // Failed, for whoever has to see to it, unless it goes on by itself.
    let is = async |status| wait_for(&f.core, &thread.id, |t, _| t.status == status).await;
    is(ThreadStatus::Error).await;
    resume(true).await.unwrap();
    is(ThreadStatus::Idle).await;
    resume(false).await.unwrap();
    is(ThreadStatus::Error).await;

    // Before the reset nothing happens; after it (and a margin) it goes on.
    resume(true).await.unwrap();
    assert!(thread_snapshot(&f.core, &thread.id).0.limit.unwrap().resume);
    assert_eq!(f.core.resume_due(resets - 1), Some(resets + 60_000));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(thread_snapshot(&f.core, &thread.id).1.len(), 1);
    assert_eq!(f.core.resume_due(resets + 60_000), None);
    // The turn that carries on, then what was queued behind the stop.
    wait_for(&f.core, &thread.id, |_, turns| {
        turns.len() == 3 && turns[2].status.is_terminal()
    })
    .await;
    let (now, turns, _, _) = thread_snapshot(&f.core, &thread.id);
    assert_eq!(turns[1].status, TurnStatus::Completed);
    assert_eq!(now.limit, None);
    assert_eq!(
        user_messages(&f.core, &thread.id),
        [
            "do the work limit:3600",
            "Continue where you left off.",
            "then this"
        ]
    );

    // A limit that doesn't say when it resets can't be waited for.
    f.core
        .handle(Request::SendMessage {
            thread_id: thread.id.clone(),
            text: "limit again".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_for(&f.core, &thread.id, |_, turns| {
        turns.len() == 4 && turns[3].status.is_terminal()
    })
    .await;
    let limit = thread_snapshot(&f.core, &thread.id).0.limit.unwrap();
    assert_eq!(limit.resets_at_ms, None);
    assert_eq!(resume(true).await.unwrap_err().code, ErrorCode::Conflict);
    // The user's next message clears it.
    f.core
        .handle(Request::SendMessage {
            thread_id: thread.id.clone(),
            text: "fine now".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    assert_eq!(thread_snapshot(&f.core, &thread.id).0.limit, None);
}

#[tokio::test]
async fn limited_threads_carry_on_by_themselves_when_set_to_and_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("db.sqlite");
    let mut config = loft_config::Config::default();
    config.threads.resume_at_reset = true;
    let opts = || CoreOptions {
        flush_interval: Duration::from_millis(20),
        config: config.clone(),
        ..Default::default()
    };
    let core = Core::new(
        Store::open(&db).unwrap(),
        vec![Arc::new(FakeHarness)],
        opts(),
    );
    let thread = new_thread(&core, dir.path()).await;
    core.handle(Request::SendMessage {
        thread_id: thread.id.clone(),
        text: "limit:3600".into(),
        attachments: vec![],
    })
    .await
    .unwrap();
    wait_for(&core, &thread.id, turn_done).await;
    let limit = thread_snapshot(&core, &thread.id).0.limit.unwrap();
    assert!(limit.resume, "the setting arms it");
    // No update waits for it, but the engine stays for it without an app.
    assert!(!core.is_busy() && core.has_work_left());
    let resets = limit.resets_at_ms.unwrap();

    // A daemon started after the reset passed acts on it.
    let core2 = Core::new(
        Store::open(&db).unwrap(),
        vec![Arc::new(FakeHarness)],
        opts(),
    );
    core2.recover().unwrap();
    let task = core2.spawn_limit_resumes();
    assert_eq!(core2.resume_due(resets + 60_000), None);
    wait_for(&core2, &thread.id, |_, turns| {
        turns.len() == 2 && turns[1].status.is_terminal()
    })
    .await;
    task.abort();
    assert_eq!(thread_snapshot(&core2, &thread.id).0.limit, None);
}

#[tokio::test]
async fn stopping_a_thread_stops_the_threads_it_spawned() {
    let f = fixture();
    let parent = new_thread(&f.core, f._dir.path()).await;
    let spawn = |top_level: bool| {
        let (core, from) = (f.core.clone(), parent.id.clone());
        async move {
            let Response::Thread { thread } = core
                .handle(Request::SpawnThread {
                    from,
                    prompt: "slow a b c".into(),
                    title: None,
                    harness: None,
                    model: None,
                    effort: None,
                    permission_mode: None,
                    worktree: false,
                    top_level,
                    chat: false,
                })
                .await
                .unwrap()
            else {
                panic!()
            };
            thread
        }
    };
    f.core
        .handle(Request::SendMessage {
            thread_id: parent.id.clone(),
            text: "slow one two three four five six".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    let child = spawn(false).await;
    let own = spawn(true).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    f.core
        .handle(Request::Interrupt {
            thread_id: parent.id.clone(),
        })
        .await
        .unwrap();
    for id in [&parent.id, &child.id, &own.id] {
        wait_for(&f.core, id, turn_done).await;
    }
    let status = |id: &ThreadId| thread_snapshot(&f.core, id).1[0].status;
    assert_eq!(status(&parent.id), TurnStatus::Interrupted);
    assert_eq!(status(&child.id), TurnStatus::Interrupted);
    // Started as a thread of its own: it isn't the parent's to stop.
    assert_eq!(status(&own.id), TurnStatus::Completed);
}

#[tokio::test]
async fn a_suggested_next_message_lasts_until_the_next_turn() {
    let dir = tempfile::tempdir().unwrap();
    let paths = scratch_paths(dir.path());
    let config = paths.config_file();
    let core = Core::new(
        Store::open(&dir.path().join("db.sqlite")).unwrap(),
        vec![Arc::new(FakeHarness)],
        CoreOptions {
            paths: Some(paths),
            flush_interval: Duration::from_millis(20),
            ..Default::default()
        },
    );
    std::fs::write(&config, "[threads]\nsuggest_next = true\n").unwrap();
    core.handle(Request::ReloadConfig).await.unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let thread = new_thread(&core, &project).await;
    let send = |text: &str| Request::SendMessage {
        thread_id: thread.id.clone(),
        text: text.into(),
        attachments: vec![],
    };
    core.handle(send("add a flag suggest:run the tests"))
        .await
        .unwrap();
    wait_for(&core, &thread.id, |t, _| {
        t.suggestion.as_deref() == Some("run the tests")
    })
    .await;
    let (t, ..) = thread_snapshot(&core, &thread.id);
    assert_eq!(t.status, ThreadStatus::Idle);

    // Sending anything (the suggestion or not) takes it away.
    core.handle(send("something else")).await.unwrap();
    wait_for(&core, &thread.id, |_, turns| turns.len() == 2).await;
    let (t, ..) = thread_snapshot(&core, &thread.id);
    assert_eq!(t.suggestion, None);
    wait_for(&core, &thread.id, turn_done).await;

    // Off, as it is unless asked for: none is offered.
    std::fs::write(&config, "").unwrap();
    core.handle(Request::ReloadConfig).await.unwrap();
    core.handle(send("again suggest:commit it")).await.unwrap();
    wait_for(&core, &thread.id, |_, turns| {
        turns.len() == 3 && turns[2].status.is_terminal()
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let (t, ..) = thread_snapshot(&core, &thread.id);
    assert_eq!(t.suggestion, None);
}

#[tokio::test]
async fn a_tab_handed_to_the_person_marks_the_thread_until_it_is_over() {
    let f = fixture();
    let thread = new_thread(&f.core, f._dir.path()).await;
    let handle = f.core.thread_handle(&thread.id).unwrap();
    handle
        .send(ThreadCmd::Handover {
            reason: Some("Sign in to GitHub".into()),
        })
        .unwrap();
    wait_for(&f.core, &thread.id, |t, _| {
        t.status == ThreadStatus::WaitingApproval
            && t.handover.as_deref() == Some("Sign in to GitHub")
    })
    .await;
    // Two tabs handed over: the first one done isn't the end of it.
    handle
        .send(ThreadCmd::Handover {
            reason: Some("Pay".into()),
        })
        .unwrap();
    handle.send(ThreadCmd::Handover { reason: None }).unwrap();
    wait_for(&f.core, &thread.id, |t, _| {
        t.handover.as_deref() == Some("Pay")
    })
    .await;
    let (t, _, _, _) = thread_snapshot(&f.core, &thread.id);
    assert_eq!(t.status, ThreadStatus::WaitingApproval);
    handle.send(ThreadCmd::Handover { reason: None }).unwrap();
    wait_for(&f.core, &thread.id, |t, _| {
        t.status == ThreadStatus::Idle && t.handover.is_none()
    })
    .await;
    // One left over when the daemon stopped is gone when it starts again.
    handle
        .send(ThreadCmd::Handover {
            reason: Some("Captcha".into()),
        })
        .unwrap();
    wait_for(&f.core, &thread.id, |t, _| t.handover.is_some()).await;
    f.core.recover().unwrap();
    let thread = f
        .core
        .with_store(|s| s.thread(&thread.id))
        .unwrap()
        .unwrap();
    assert_eq!(thread.handover, None);
    assert_eq!(thread.status, ThreadStatus::Idle);
}

/// What an agent's tab tools answer with no browser to run: the status says
/// why, and nothing is handed over or opened under a bad name.
#[tokio::test]
async fn tab_tools_without_a_browser() {
    use loft_page_script::{BrowserCommand, TabsOp};
    let f = fixture();
    let thread = new_thread(&f.core, f._dir.path()).await;
    let status = f
        .core
        .browser_call(&thread.id, None, BrowserCommand::Status)
        .await
        .unwrap();
    assert_eq!(status.value["browser"]["available"], false);
    assert_eq!(status.value["browser"]["running"], false);
    assert!(status.value["browser"]["problem"].is_string());
    assert_eq!(status.value["tabs"], serde_json::json!([]));
    let tabs = |op, name: Option<&str>, origins: Vec<String>| BrowserCommand::Tabs {
        op,
        name: name.map(str::to_owned),
        url: None,
        allowed_origins: origins,
        read_only: false,
        all: false,
    };
    let list = f
        .core
        .browser_call(&thread.id, None, tabs(TabsOp::List, None, Vec::new()))
        .await
        .unwrap();
    assert_eq!(list.value["tabs"], serde_json::json!([]));
    let named = f
        .core
        .browser_call(
            &thread.id,
            None,
            tabs(TabsOp::New, Some("Not A Name"), Vec::new()),
        )
        .await
        .unwrap_err();
    assert_eq!(named.code, ErrorCode::BadRequest);
    let origins = f
        .core
        .browser_call(&thread.id, None, tabs(TabsOp::New, None, vec!["*".into()]))
        .await
        .unwrap_err();
    assert_eq!(origins.code, ErrorCode::BadRequest);
    let handed = f
        .core
        .browser_call(
            &thread.id,
            None,
            BrowserCommand::Handoff {
                reason: "Sign in".into(),
                timeout_secs: Some(1),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(handed.code, ErrorCode::NotFound);
    assert!(
        handed.message.contains("no browser tab"),
        "{}",
        handed.message
    );
    let unknown = f
        .core
        .browser_call(
            &thread.id,
            Some("docs"),
            BrowserCommand::Snapshot { within: None },
        )
        .await
        .unwrap_err();
    assert_eq!(unknown.code, ErrorCode::NotFound);
    assert!(unknown.message.contains("`docs`"), "{}", unknown.message);
    // The thread's status is untouched by any of it.
    let (t, _, _, _) = thread_snapshot(&f.core, &thread.id);
    assert_eq!(t.status, ThreadStatus::Idle);
}

/// The key of a session of `thread`'s agent, and who holds it. Dropping the
/// key ends the session.
pub(crate) fn agent_of(
    core: &Core,
    thread: &ThreadId,
) -> (crate::agent_role::SessionKey, crate::AgentPass) {
    let key = core.agent_keys.issue(thread);
    let agent = core.agent_with_key(key.expose()).unwrap();
    (key, agent)
}

/// Aere Agents' tools can run without a question in every mode, so through
/// them an agent never gets more than its own thread's permission mode.
#[tokio::test]
async fn agents_never_grant_more_than_their_own_mode() {
    use loft_protocol::{AutomationSpec, Schedule};
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    let core = Core::new(
        Store::open(&dir.path().join("db.sqlite")).unwrap(),
        vec![Arc::new(FakeHarness)],
        CoreOptions {
            paths: Some(Paths::new(dir.path())),
            flush_interval: Duration::from_millis(20),
            ..Default::default()
        },
    );
    let thread = new_thread(&core, &work).await;
    let (_key, agent) = agent_of(&core, &thread.id);
    let set_mode = |mode: PermissionMode| {
        core.handle(Request::SetPermissionMode {
            thread_id: thread.id.clone(),
            mode: Some(mode),
            id: None,
            agent: None,
        })
    };
    set_mode(PermissionMode::ReadOnly).await.unwrap();
    let forbidden = |r: CoreResult<Response>| matches!(r, Err(e) if e.code == ErrorCode::Forbidden);
    let automation = |mode: Option<PermissionMode>| {
        core.handle_agent(
            Request::SaveAutomation {
                id: None,
                spec: AutomationSpec {
                    name: "Nightly".into(),
                    prompt: "check the build".into(),
                    project_id: thread.project_id.clone(),
                    schedule: Schedule::Interval { minutes: 60 },
                    enabled: false,
                    harness: Some(HarnessId(HarnessId::FAKE.into())),
                    model: None,
                    effort: None,
                    permission_mode: mode,
                    worktree: false,
                    reuse_thread: false,
                },
                from: Some(thread.id.clone()),
            },
            &agent,
        )
    };

    // A read-only thread makes nothing that may do more.
    assert!(forbidden(
        automation(Some(PermissionMode::FullAccess)).await
    ));
    // Unset: the default for new threads, which does more.
    let quick = |f| tokio::time::timeout(Duration::from_secs(30), f);
    let unset = quick(automation(None)).await;
    assert!(forbidden(unset.expect("asked instead of refused")));
    // Within its mode, the person is asked first.
    let (made, _) = tokio::join!(
        automation(Some(PermissionMode::ReadOnly)),
        answer_agent(&core, &thread.id, DecisionKind::AllowOnce)
    );
    made.unwrap();

    // Declined, it isn't made.
    let (made, _) = tokio::join!(
        automation(Some(PermissionMode::ReadOnly)),
        answer_agent(&core, &thread.id, DecisionKind::Deny)
    );
    assert!(forbidden(made));
    let Response::Json { value } = core.handle(Request::ListAutomations).await.unwrap() else {
        panic!()
    };
    assert_eq!(value.as_array().unwrap().len(), 1);

    // A thread left to what its agent has by itself counts as one that asks,
    // whatever new ones start in.
    core.handle(Request::SetPermissionMode {
        thread_id: thread.id.clone(),
        mode: None,
        id: None,
        agent: None,
    })
    .await
    .unwrap();
    assert!(forbidden(
        automation(Some(PermissionMode::AcceptEdits)).await
    ));
    let unset = quick(automation(None)).await;
    assert!(forbidden(unset.expect("asked instead of refused")));

    // A full-access agent could run anything anyway: nothing is asked.
    set_mode(PermissionMode::FullAccess).await.unwrap();
    quick(automation(Some(PermissionMode::FullAccess)))
        .await
        .expect("asked a full-access agent")
        .unwrap();
}

/// Answer the next thing an agent's own tools asked about in `thread`.
pub(crate) async fn answer_agent(core: &Arc<Core>, thread: &ThreadId, decision: DecisionKind) {
    wait_for(core, thread, |t, _| {
        t.status == ThreadStatus::WaitingApproval
    })
    .await;
    let (_, _, _, requests) = thread_snapshot(core, thread);
    let request = requests
        .iter()
        .find(|r| r.status == RequestStatus::Open)
        .unwrap();
    assert!(request.title.starts_with("Aere Agents: "), "{request:?}");
    core.handle(Request::RespondRequest {
        thread_id: thread.clone(),
        request_id: request.id.clone(),
        decision,
        reply: None,
    })
    .await
    .unwrap();
}

/// In every mode an agent reads its own project's threads, the ones it
/// started or was started from, and the ones the person named to it with
/// `@`; never others because an agent's own text names them.
#[tokio::test]
async fn agents_read_only_threads_in_their_scope() {
    let dir = tempfile::tempdir().unwrap();
    let (here, there) = (dir.path().join("here"), dir.path().join("there"));
    std::fs::create_dir_all(&here).unwrap();
    std::fs::create_dir_all(&there).unwrap();
    let core = Core::new(
        Store::open(&dir.path().join("db.sqlite")).unwrap(),
        vec![Arc::new(FakeHarness)],
        CoreOptions {
            chats_dir: dir.path().join("chats"),
            scratch_dir: dir.path().join("scratch"),
            paths: Some(Paths::new(dir.path())),
            flush_interval: Duration::from_millis(20),
            ..Default::default()
        },
    );
    let me = new_thread(&core, &here).await;
    core.handle(Request::SetPermissionMode {
        thread_id: me.id.clone(),
        mode: Some(PermissionMode::Auto),
        id: None,
        agent: None,
    })
    .await
    .unwrap();
    let sibling = new_thread(&core, &here).await;
    let named = new_thread(&core, &there).await;
    let unnamed = new_thread(&core, &there).await;
    let mentioned_by_agent = new_thread(&core, &there).await;
    let reference = |t: &Thread| {
        format!(
            "{}T{}{}{}",
            loft_protocol::thread_ref::OPEN,
            loft_protocol::thread_ref::ID,
            t.id.as_str(),
            loft_protocol::thread_ref::CLOSE
        )
    };
    // The person names one thread over there…
    core.handle(Request::SendMessage {
        thread_id: me.id.clone(),
        text: format!("Compare with this:\n\n{}", reference(&named)),
        attachments: vec![],
    })
    .await
    .unwrap();
    wait_for(&core, &me.id, turn_done).await;
    // …and the agent's own answer names another, which grants nothing.
    let (_, _, items, _) = thread_snapshot(&core, &me.id);
    let mut forged = items.last().unwrap().clone();
    forged.id = ItemId::new();
    forged.body = ItemBody::AssistantMessage {
        text: reference(&mentioned_by_agent),
    };
    core.commit(vec![Event::ItemUpserted { item: forged }])
        .unwrap();
    // It starts one in another project itself (the chats').
    let Response::Thread { thread: child } = core
        .handle(Request::SpawnThread {
            from: me.id.clone(),
            prompt: "look".into(),
            title: None,
            harness: None,
            model: None,
            effort: None,
            permission_mode: None,
            worktree: false,
            top_level: false,
            chat: true,
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_ne!(child.project_id, me.project_id);

    let from = Some(me.id.clone());
    let read = |id: &ThreadId, from: Option<ThreadId>| {
        core.handle(Request::ReadThread {
            thread_id: id.clone(),
            detail: loft_protocol::ReadDetail::Summary,
            from,
        })
    };
    let listed = |from: Option<ThreadId>| async {
        let Response::Json { value } = core
            .handle(Request::ListThreads {
                query: None,
                project_id: None,
                from,
            })
            .await
            .unwrap()
        else {
            panic!()
        };
        value.to_string()
    };
    for t in [&me, &sibling, &named, &child] {
        read(&t.id, from.clone()).await.unwrap();
        assert!(listed(from.clone()).await.contains(t.id.as_str()));
    }
    for t in [&unnamed, &mentioned_by_agent] {
        let err = read(&t.id, from.clone()).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::NotFound);
        assert!(!listed(from.clone()).await.contains(t.id.as_str()));
        for request in [
            Request::GetDiff {
                thread_id: t.id.clone(),
                scope: loft_protocol::DiffScope::Thread,
                from: from.clone(),
            },
            Request::ThreadOutcome {
                thread_id: t.id.clone(),
                from: from.clone(),
            },
        ] {
            assert!(core.handle(request).await.is_err());
        }
        // The person's app reads anything.
        read(&t.id, None).await.unwrap();
    }
    // The child sees its parent too.
    read(&me.id, Some(child.id.clone())).await.unwrap();

    // Full access is about its own work, not about other projects.
    core.handle(Request::SetPermissionMode {
        thread_id: me.id.clone(),
        mode: Some(PermissionMode::FullAccess),
        id: None,
        agent: None,
    })
    .await
    .unwrap();
    assert!(read(&unnamed.id, from.clone()).await.is_err());
    assert!(!listed(from.clone()).await.contains(unnamed.id.as_str()));
}

/// What an agent asks to do through Aere Agents' tools waits for the
/// person's answer; a turn that ends first counts as no.
#[tokio::test]
async fn an_agents_ask_waits_for_the_person() {
    let f = fixture();
    let thread = new_thread(&f.core, f._dir.path()).await;
    let ask = || {
        f.core.ask_agent(
            &thread.id,
            "delete the automation “x”".into(),
            "because".into(),
        )
    };
    let (allowed, _) = tokio::join!(
        ask(),
        answer_agent(&f.core, &thread.id, DecisionKind::AllowOnce)
    );
    allowed.unwrap();
    let (denied, _) = tokio::join!(ask(), answer_agent(&f.core, &thread.id, DecisionKind::Deny));
    assert_eq!(denied.unwrap_err().code, ErrorCode::Forbidden);
    // The answer is written down before the thread goes on, however long
    // whoever asked takes to look.
    let (noted, heard) = std::sync::mpsc::channel();
    let asked = f.core.ask_agent_for(
        &thread.id,
        "x".into(),
        "because".into(),
        None,
        vec![DecisionKind::AllowOnce, DecisionKind::Deny],
        move |decision| noted.send(decision).unwrap(),
    );
    tokio::pin!(asked);
    tokio::select! {
        biased;
        _ = &mut asked => panic!("nobody answered"),
        () = std::future::ready(()) => {}
    }
    answer_agent(&f.core, &thread.id, DecisionKind::AllowOnce).await;
    assert_eq!(heard.try_recv(), Ok(DecisionKind::AllowOnce));
    assert_eq!(asked.await.unwrap(), Some(DecisionKind::AllowOnce));
    let (_, _, _, requests) = thread_snapshot(&f.core, &thread.id);
    assert!(requests.iter().all(|r| r.status == RequestStatus::Resolved));
    assert_eq!(
        thread_snapshot(&f.core, &thread.id).0.status,
        ThreadStatus::Idle
    );

    // Asked during a turn that is then stopped: no.
    f.core
        .handle(Request::SendMessage {
            thread_id: thread.id.clone(),
            text: "slow a b c d e f g h".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    let stop = async {
        wait_for(&f.core, &thread.id, |t, _| {
            t.status == ThreadStatus::WaitingApproval
        })
        .await;
        f.core
            .handle(Request::Interrupt {
                thread_id: thread.id.clone(),
            })
            .await
            .unwrap();
    };
    let (stopped, _) = tokio::join!(ask(), stop);
    assert_eq!(stopped.unwrap_err().code, ErrorCode::Forbidden);
}

/// An agent's browser asks about a site once, and the answer holds for as
/// long as the card said.
#[tokio::test]
async fn a_site_is_asked_about_and_the_answer_holds_as_long_as_it_says() {
    let f = fixture();
    let thread = new_thread(&f.core, f._dir.path()).await;
    let other = new_thread(&f.core, f._dir.path()).await;
    // What the thread's browser commands have to pass.
    let gate = f.core.drive_options(Some(&thread)).await.gate.unwrap();
    let site = |url: &str| crate::sites::Site::of(url).unwrap();
    let bank = site("https://bank.example/login");
    let turn = async |text: &str| {
        f.core
            .handle(Request::SendMessage {
                thread_id: thread.id.clone(),
                text: text.into(),
                attachments: vec![],
            })
            .await
            .unwrap();
        wait_for(&f.core, &thread.id, turn_done).await;
    };

    // Two commands at once: one card, which says what a yes allows.
    let look = async {
        wait_for(&f.core, &thread.id, |t, _| {
            t.status == ThreadStatus::WaitingApproval
        })
        .await;
        let (_, _, _, requests) = thread_snapshot(&f.core, &thread.id);
        let open: Vec<_> = requests
            .iter()
            .filter(|r| r.status == RequestStatus::Open)
            .collect();
        assert_eq!(open.len(), 1);
        assert_eq!(
            open[0].title,
            "Aere Agents: use bank.example in this project's browser"
        );
        assert_eq!(
            open[0].detail["ask"],
            "Use bank.example in this project's browser?"
        );
        assert_eq!(
            open[0].detail["covers"],
            "bank.example in this chat, until Aere stops"
        );
        assert_eq!(open[0].detail[waits::DOES], waits::OPENS_SITE);
        assert_eq!(
            open[0].options,
            [
                DecisionKind::AllowOnce,
                DecisionKind::AllowSession,
                DecisionKind::Deny
            ]
        );
        answer_agent(&f.core, &thread.id, DecisionKind::AllowOnce).await;
    };
    let (first, second, ()) = tokio::join!(
        gate.ask(bank.clone(), false),
        gate.ask(bank.clone(), false),
        look
    );
    first.unwrap();
    second.unwrap();
    assert!(gate.allows(&site("https://bank.example/account")));
    assert!(!gate.allows(&site("https://shop.example")));
    assert!(!f.core.site_gate(&other.id).allows(&bank));

    // Until the turn ends.
    turn("one").await;
    assert!(!gate.allows(&bank));

    // Also when the answer comes between two turns.
    let (late, ()) = tokio::join!(
        gate.ask(bank.clone(), true),
        answer_agent(&f.core, &thread.id, DecisionKind::AllowOnce)
    );
    late.unwrap();
    // (A notification says that it sends something there.)
    let (_, _, _, requests) = thread_snapshot(&f.core, &thread.id);
    let sends = |r: &&loft_protocol::RuntimeRequest| r.detail[waits::DOES] == waits::SENDS_FORM;
    assert_eq!(requests.iter().filter(sends).count(), 1);
    f.core
        .handle(Request::SendMessage {
            thread_id: thread.id.clone(),
            text: "slow a b c d e f g h".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_for(&f.core, &thread.id, |t, _| {
        t.status == ThreadStatus::Running
    })
    .await;
    assert!(!gate.allows(&bank));
    f.core
        .handle(Request::Interrupt {
            thread_id: thread.id.clone(),
        })
        .await
        .unwrap();
    wait_for(&f.core, &thread.id, turn_done).await;

    // A no isn't asked about again in the same turn.
    let (no, ()) = tokio::join!(
        gate.ask(bank.clone(), false),
        answer_agent(&f.core, &thread.id, DecisionKind::Deny)
    );
    let said = no.unwrap_err();
    assert!(said.contains("bank.example"), "{said}");
    gate.ask(bank.clone(), false).await.unwrap_err();
    assert_eq!(
        thread_snapshot(&f.core, &thread.id).0.status,
        ThreadStatus::Idle
    );

    // For the session: past the turn's end, until the cookies are cleared.
    turn("two").await;
    let (yes, ()) = tokio::join!(
        gate.ask(bank.clone(), false),
        answer_agent(&f.core, &thread.id, DecisionKind::AllowSession)
    );
    yes.unwrap();
    turn("three").await;
    assert!(gate.allows(&bank));
    f.core.forget_sites();
    assert!(!gate.allows(&bank));

    // Nobody is asked while no agent is there, and somebody is once one
    // came again.
    let id = || thread.id.clone();
    let away = Request::ArchiveThread {
        thread_id: id(),
        force: true,
    };
    f.core.handle(away).await.unwrap();
    let back = Request::UnarchiveThread { thread_id: id() };
    f.core.handle(back).await.unwrap();
    gate.ask(bank.clone(), false).await.unwrap_err();
    turn("four").await;
    let (yes, ()) = tokio::join!(
        gate.ask(bank.clone(), false),
        answer_agent(&f.core, &thread.id, DecisionKind::AllowOnce)
    );
    yes.unwrap();

    // An agent that may do anything on this computer isn't asked.
    f.core
        .handle(Request::SetPermissionMode {
            thread_id: thread.id.clone(),
            mode: Some(PermissionMode::FullAccess),
            id: None,
            agent: None,
        })
        .await
        .unwrap();
    assert!(gate.allows(&bank));
    gate.ask(bank, false).await.unwrap();
}

/// A yes for a site given while a turn runs goes when that turn ends, not
/// only when the next one starts.
#[tokio::test]
async fn a_yes_for_a_site_ends_with_its_turn() {
    let (f, thread, ends) = handed().await;
    let gate = f.core.site_gate(&thread.id);
    let bank = crate::sites::Site::of("https://bank.example/").unwrap();
    let (yes, ()) = tokio::join!(
        gate.ask(bank.clone(), false),
        answer_agent(&f.core, &thread.id, DecisionKind::AllowOnce)
    );
    yes.unwrap();
    assert!(gate.allows(&bank));
    ends.emit(loft_harness::HarnessEvent::TurnCompleted {
        status: TurnStatus::Completed,
        usage: None,
        error: None,
    });
    wait_for(&f.core, &thread.id, turn_done).await;
    assert!(!gate.allows(&bank));
}

/// So does one given between two turns when the agent's session ends, and
/// one given in a turn when the chat is put away in the middle of it. What
/// was asked there and not answered isn't open any more either.
#[tokio::test]
async fn a_yes_for_a_site_ends_with_its_session() {
    let (f, thread, ends) = handed().await;
    let gate = f.core.site_gate(&thread.id);
    let bank = crate::sites::Site::of("https://bank.example/").unwrap();
    let allow = async || {
        let (yes, ()) = tokio::join!(
            gate.ask(bank.clone(), false),
            answer_agent(&f.core, &thread.id, DecisionKind::AllowOnce)
        );
        yes.unwrap();
        assert!(gate.allows(&bank));
    };
    ends.emit(loft_harness::HarnessEvent::TurnCompleted {
        status: TurnStatus::Completed,
        usage: None,
        error: None,
    });
    wait_for(&f.core, &thread.id, turn_done).await;
    allow().await;
    ends.emit(loft_harness::HarnessEvent::Exited {
        code: Some(0),
        stderr_tail: String::new(),
    });
    tokio::time::timeout(Duration::from_secs(10), async {
        while gate.allows(&bank) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the yes outlived the session");
    // Nobody is asked for an agent that has gone.
    let asked = thread_snapshot(&f.core, &thread.id).3.len();
    gate.ask(bank.clone(), false).await.unwrap_err();
    assert_eq!(thread_snapshot(&f.core, &thread.id).3.len(), asked);

    let (f, thread, ends) = handed().await;
    let gate = f.core.site_gate(&thread.id);
    let (yes, ()) = tokio::join!(
        gate.ask(bank.clone(), false),
        answer_agent(&f.core, &thread.id, DecisionKind::AllowOnce)
    );
    yes.unwrap();
    ends.emit(asks("rm"));
    wait_for(&f.core, &thread.id, |t, _| {
        t.status == ThreadStatus::WaitingApproval
    })
    .await;
    assert!(gate.allows(&bank));
    // It ends when it is told to, and not before.
    let mut ends = ends;
    tokio::spawn(async move {
        while !matches!(
            ends.commands.recv().await,
            Some(loft_harness::SessionCommand::Shutdown) | None
        ) {}
        drop(ends);
    });
    f.core
        .handle(Request::ArchiveThread {
            thread_id: thread.id.clone(),
            force: true,
        })
        .await
        .unwrap();
    assert!(!gate.allows(&bank));
    // Nor for one whose chat was put away: it stays where it is, also when
    // a script the agent left behind calls the person.
    gate.ask(bank.clone(), false).await.unwrap_err();
    let come = loft_page_script::BrowserCommand::Handoff {
        reason: "come".into(),
        timeout_secs: Some(1),
    };
    let over = f.core.browser_call(&thread.id, None, come).await;
    assert_eq!(over.unwrap_err().code, ErrorCode::Forbidden);
    let (t, _, _, requests) = thread_snapshot(&f.core, &thread.id);
    assert_eq!(t.status, ThreadStatus::Archived);
    assert!(
        requests.iter().all(|r| r.status != RequestStatus::Open),
        "{requests:?}"
    );
}

/// A thread's new session may begin before its old one has ended, and that
/// end takes nothing from it. A thread that is being stopped has no agent
/// from the first moment on.
#[tokio::test]
async fn an_old_sessions_late_end_is_not_the_new_ones() {
    let (f, thread, mut old, mut sessions) = handed_on().await;
    let gate = f.core.site_gate(&thread.id);
    let bank = crate::sites::Site::of("https://bank.example/").unwrap();
    old.emit(loft_harness::HarnessEvent::TurnCompleted {
        status: TurnStatus::Completed,
        usage: None,
        error: None,
    });
    wait_for(&f.core, &thread.id, turn_done).await;
    // As when the thread moves to another folder, but slower to end.
    let actor = crate::lock(&f.core.threads).remove(&thread.id).unwrap();
    f.core
        .handle(Request::SendMessage {
            thread_id: thread.id.clone(),
            text: "on".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    let _new = sessions.recv().await.unwrap();
    drop(actor);
    while !matches!(
        old.commands.recv().await.expect("the old session is told"),
        loft_harness::SessionCommand::Shutdown
    ) {}
    drop(old);
    let (yes, ()) = tokio::join!(
        gate.ask(bank.clone(), false),
        answer_agent(&f.core, &thread.id, DecisionKind::AllowOnce)
    );
    yes.unwrap();
    assert!(gate.allows(&bank));

    let stop = f.core.stop_thread_actor(&thread.id);
    tokio::pin!(stop);
    tokio::select! {
        biased;
        _ = &mut stop => panic!("it ended before it was told"),
        () = std::future::ready(()) => {}
    }
    assert!(f.core.sites.agent_left(&thread.id));
}

/// A project's browser keeps its sign-ins in a folder of its own, which
/// goes when the project does.
#[tokio::test]
async fn each_project_has_a_browser_profile_that_goes_with_it() {
    let dir = tempfile::tempdir().unwrap();
    let (one, two) = (dir.path().join("one"), dir.path().join("two"));
    std::fs::create_dir_all(&one).unwrap();
    std::fs::create_dir_all(&two).unwrap();
    let core = Core::new(
        Store::open(&dir.path().join("db.sqlite")).unwrap(),
        vec![Arc::new(FakeHarness)],
        CoreOptions {
            paths: Some(loft_config::Paths::new(dir.path())),
            ..Default::default()
        },
    );
    let (a, again, b) = (
        new_thread(&core, &one).await,
        new_thread(&core, &one).await,
        new_thread(&core, &two).await,
    );
    let profile = |t: &Thread| core.browser_setup(&t.id).unwrap().0;
    assert_eq!(profile(&a), profile(&again));
    assert_ne!(profile(&a), profile(&b));
    let (first, second) = (profile(&a), profile(&b));
    // In the folder agents are told to keep out of.
    let projects = dir.path().join("private/browser/projects");
    for kept in [&first, &second] {
        assert!(kept.starts_with(&projects));
        std::fs::create_dir_all(kept.join("Default")).unwrap();
        std::fs::write(kept.join("Default").join("Cookies"), "x").unwrap();
    }
    core.handle(Request::RemoveProject {
        project_id: a.project_id.clone(),
    })
    .await
    .unwrap();
    assert!(!first.exists());
    assert!(second.join("Default").join("Cookies").exists());
}

/// Out-of-band secret delivery: prompts even in FullAccess, writes directly to
/// disk, never leaks the secret into tool responses, event broadcasts, thread
/// snapshots, transcripts, or the SQLite database file.
#[tokio::test]
async fn a_secret_request_delivers_out_of_band_without_leaking() {
    let f = fixture();
    let thread = new_thread(&f.core, f._dir.path()).await;
    // Even FullAccess must still prompt the user for a secret.
    f.core
        .handle(Request::SetPermissionMode {
            thread_id: thread.id.clone(),
            mode: Some(PermissionMode::FullAccess),
            id: None,
            agent: None,
        })
        .await
        .unwrap();

    let mut bus = f.core.subscribe();
    let canary = "s3cr3t-canary-99887766";

    // 1. Ephemeral file delivery + delete_secret.
    let ask_ephemeral = f.core.handle(Request::RequestSecret {
        thread_id: thread.id.clone(),
        label: "Staging DB password".into(),
        reason: "Run schema migration".into(),
        target: loft_protocol::SecretTarget::EphemeralFile { ttl_seconds: 120 },
    });
    let submit_ephemeral = async {
        wait_for(&f.core, &thread.id, |t, _| {
            t.status == ThreadStatus::WaitingApproval
        })
        .await;
        let (_, _, _, reqs) = thread_snapshot(&f.core, &thread.id);
        let open = reqs
            .into_iter()
            .find(|r| r.status == RequestStatus::Open)
            .expect("open secret request");
        assert_eq!(open.kind, loft_protocol::RequestKind::Secret);
        let prompt = open.secret_prompt().expect("secret prompt detail");
        assert_eq!(prompt.label, "Staging DB password");
        assert_eq!(prompt.reason, "Run schema migration");

        // RespondRequest AllowOnce is refused for secret prompts.
        let bad = f
            .core
            .handle(Request::RespondRequest {
                thread_id: thread.id.clone(),
                request_id: open.id.clone(),
                decision: DecisionKind::AllowOnce,
                reply: None,
            })
            .await;
        assert_eq!(bad.unwrap_err().code, ErrorCode::BadRequest);

        f.core
            .handle(Request::SubmitSecret {
                thread_id: thread.id.clone(),
                request_id: open.id,
                value: Some(loft_protocol::SecretString::new(canary)),
            })
            .await
            .unwrap();
    };
    let (resp, _) = tokio::join!(ask_ephemeral, submit_ephemeral);
    let Response::Json { value } = resp.unwrap() else {
        panic!("expected Json metadata");
    };
    assert_eq!(value["status"], "provided");
    assert_eq!(value["target"]["kind"], "ephemeral_file");
    assert!(!value.to_string().contains(canary));
    let secret_path = value["target"]["path"].as_str().unwrap().to_owned();
    assert_eq!(std::fs::read_to_string(&secret_path).unwrap(), canary);

    f.core
        .handle(Request::DeleteSecret {
            path: secret_path.clone(),
        })
        .await
        .unwrap();
    assert!(!std::path::Path::new(&secret_path).exists());

    // 2. Env file delivery.
    let ask_env = f.core.handle(Request::RequestSecret {
        thread_id: thread.id.clone(),
        label: "API key".into(),
        reason: "Configure local env".into(),
        target: loft_protocol::SecretTarget::EnvFile {
            path: ".env.local".into(),
            env_key: "MY_API_KEY".into(),
        },
    });
    let submit_env = async {
        wait_for(&f.core, &thread.id, |t, _| {
            t.status == ThreadStatus::WaitingApproval
        })
        .await;
        let (_, _, _, reqs) = thread_snapshot(&f.core, &thread.id);
        let open = reqs
            .into_iter()
            .find(|r| r.status == RequestStatus::Open)
            .expect("open env secret request");
        let prompt = open.secret_prompt().unwrap();
        assert!(prompt.resolved_path.ends_with(".env.local"));
        f.core
            .handle(Request::SubmitSecret {
                thread_id: thread.id.clone(),
                request_id: open.id,
                value: Some(loft_protocol::SecretString::new(canary)),
            })
            .await
            .unwrap();
    };
    let (env_resp, _) = tokio::join!(ask_env, submit_env);
    let Response::Json { value: env_meta } = env_resp.unwrap() else {
        panic!("expected Json");
    };
    assert_eq!(env_meta["target"]["env_key"], "MY_API_KEY");
    assert!(!env_meta.to_string().contains(canary));
    let env_contents = std::fs::read_to_string(f._dir.path().join(".env.local")).unwrap();
    assert!(env_contents.contains(&format!("MY_API_KEY={canary}")));

    // 3. Cancel returns Forbidden and writes nothing.
    let cancel_file = f._dir.path().join("never-written.txt");
    let ask_cancel = f.core.handle(Request::RequestSecret {
        thread_id: thread.id.clone(),
        label: "Token".into(),
        reason: "Test cancel".into(),
        target: loft_protocol::SecretTarget::File {
            path: "never-written.txt".into(),
            append_newline: false,
        },
    });
    let do_cancel = async {
        wait_for(&f.core, &thread.id, |t, _| {
            t.status == ThreadStatus::WaitingApproval
        })
        .await;
        let (_, _, _, reqs) = thread_snapshot(&f.core, &thread.id);
        let open = reqs
            .into_iter()
            .find(|r| r.status == RequestStatus::Open)
            .unwrap();
        f.core
            .handle(Request::SubmitSecret {
                thread_id: thread.id.clone(),
                request_id: open.id,
                value: None,
            })
            .await
            .unwrap();
    };
    let (canceled, _) = tokio::join!(ask_cancel, do_cancel);
    assert_eq!(canceled.unwrap_err().code, ErrorCode::Forbidden);
    assert!(!cancel_file.exists());

    // 4. Zero-leak audit: check events, snapshot, transcript, and raw SQLite DB.
    while let Ok(msg) = bus.try_recv() {
        if let BusMsg::Event(env) = msg {
            let serialized = serde_json::to_string(&env).unwrap();
            assert!(!serialized.contains(canary), "leaked in event bus");
        }
    }
    let (t, turns, items, reqs) = thread_snapshot(&f.core, &thread.id);
    assert!(
        !serde_json::to_string(&(&t, &turns, &items, &reqs))
            .unwrap()
            .contains(canary)
    );
    let Response::Text { text: transcript } = f
        .core
        .handle(Request::ReadThread {
            thread_id: thread.id.clone(),
            detail: loft_protocol::ReadDetail::Full,
            from: None,
        })
        .await
        .unwrap()
    else {
        panic!("expected Text");
    };
    assert!(!transcript.contains(canary));
    let db_bytes = std::fs::read(&f.db).unwrap();
    assert!(
        !db_bytes
            .windows(canary.len())
            .any(|w| w == canary.as_bytes()),
        "secret leaked into SQLite database!"
    );

    // 5. Startup recovery sweeps leftover ephemeral secret files.
    let stale = f._dir.path().join("secrets/secret-stale-test");
    std::fs::create_dir_all(stale.parent().unwrap()).unwrap();
    std::fs::write(&stale, "old-secret").unwrap();
    f.core.recover().unwrap();
    assert!(!stale.exists());
}

/// An icon is copied into Aere Agents' home, where browser sessions can read
/// it: only an image is, whatever another file is called.
#[tokio::test]
async fn only_images_become_project_icons() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let work = dir.path().join("work");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&work).unwrap();
    let core = Core::new(
        Store::open(&dir.path().join("db.sqlite")).unwrap(),
        vec![Arc::new(FakeHarness)],
        CoreOptions {
            paths: Some(Paths::new(&home)),
            ..Default::default()
        },
    );
    let project = new_thread(&core, &work).await.project_id;
    let set = |path: &std::path::Path| {
        core.handle(Request::SetProjectIcon {
            project_id: project.clone(),
            icon: Some(path.to_string_lossy().into_owned()),
        })
    };
    let key = dir.path().join("id_ed25519");
    std::fs::write(&key, "-----BEGIN OPENSSH PRIVATE KEY-----\n").unwrap();
    assert!(set(&key).await.is_err(), "no extension: was copied as .png");
    let named = dir.path().join("key.png");
    std::fs::copy(&key, &named).unwrap();
    assert!(set(&named).await.is_err());
    // Not in the icons folder just by naming it in the path.
    std::fs::create_dir_all(home.join("icons")).unwrap();
    assert!(set(&home.join("icons/../../key.png")).await.is_err());
    assert!(!home.join("icons").read_dir().unwrap().any(|_| true));

    let png = dir.path().join("logo.png");
    std::fs::write(&png, b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR").unwrap();
    let Response::Project { project } = set(&png).await.unwrap() else {
        panic!()
    };
    assert!(
        project
            .icon
            .unwrap()
            .starts_with(&*home.join("icons").to_string_lossy())
    );
}

/// An agent's browser opens local pages from its workspace unless its
/// thread has full access.
#[tokio::test]
async fn only_full_access_opens_any_local_file() {
    let mut f = fixture();
    let paths = scratch_paths(&f._dir.path().join("home"));
    let private = paths.private_dir();
    f.core = Core::new(
        Store::open(&f.db).unwrap(),
        vec![Arc::new(FakeHarness)],
        CoreOptions {
            paths: Some(paths),
            ..Default::default()
        },
    );
    let thread = new_thread(&f.core, f._dir.path()).await;
    let mut unset = thread.clone();
    unset.permission_mode = None;
    assert!(!f.core.drive_options(Some(&unset)).await.any_local_file);
    let options = f.core.drive_options(Some(&thread)).await;
    assert!(!options.any_local_file);
    assert_eq!(options.private_dir, Some(private));
    assert!(
        options
            .file_roots
            .contains(&std::path::PathBuf::from(&thread.cwd))
    );
    f.core
        .handle(Request::SetPermissionMode {
            thread_id: thread.id.clone(),
            mode: Some(PermissionMode::FullAccess),
            id: None,
            agent: None,
        })
        .await
        .unwrap();
    let thread = f
        .core
        .with_store(|s| s.thread(&thread.id))
        .unwrap()
        .unwrap();
    assert!(f.core.drive_options(Some(&thread)).await.any_local_file);
}

// One-off answers (titles, suggestions) carry the user's conversation, and
// every account can read a process's arguments (`/proc/<pid>/cmdline`,
// `ps`): each agent CLI gets the prompt on stdin. Its stand-ins are shell
// scripts.
#[cfg(unix)]
#[tokio::test]
async fn one_off_prompts_go_on_stdin_never_the_command_line() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("log");
    std::fs::create_dir_all(&log).unwrap();
    let names = ["claude", "codex", "opencode"];
    let mut config = String::new();
    for name in names {
        let script = dir.path().join(name);
        loft_config::write_program(
            &script,
            format!(
                "#!/bin/sh\n\
                 printf '%s\\n' \"$@\" > '{log}/{name}.argv'\n\
                 /bin/cat > '{log}/{name}.stdin'\n\
                 printf 'answer from {name}'\n",
                log = log.display()
            ),
        )
        .unwrap();
        config += &format!("[harness.{name}]\npath = \"{}\"\n", script.display());
    }
    let paths = scratch_paths(dir.path());
    let config_file = paths.config_file();
    std::fs::write(&config_file, config).unwrap();
    // An empty PATH: never this computer's real agent CLIs.
    let empty = dir.path().join("empty-bin");
    std::fs::create_dir_all(&empty).unwrap();
    let core = Core::new(
        Store::open(&dir.path().join("db.sqlite")).unwrap(),
        vec![Arc::new(FakeHarness)],
        CoreOptions {
            paths: Some(paths),
            env: Arc::new([("PATH".to_owned(), empty.display().to_string())].into()),
            ..Default::default()
        },
    );
    core.handle(Request::ReloadConfig).await.unwrap();
    assert!(
        core.config()
            .harness
            .opencode
            .path
            .starts_with(&*dir.path().to_string_lossy())
    );
    let prompt = "Title this: my secret plan, 'quoted' and -dashed\nsecond line";
    for name in names {
        let Response::Text { text } = core
            .handle(Request::AskOnce {
                prompt: prompt.to_owned(),
                harness: Some(HarnessId(name.into())),
                model: Some("m1".into()),
            })
            .await
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(text, format!("answer from {name}"));
        let argv = std::fs::read_to_string(log.join(format!("{name}.argv"))).unwrap();
        assert!(
            !argv.contains("secret"),
            "{name} got the prompt as an argument: {argv}"
        );
        assert!(argv.contains("m1"), "{name}: {argv}");
        let stdin = std::fs::read_to_string(log.join(format!("{name}.stdin"))).unwrap();
        assert_eq!(stdin, prompt, "{name}'s stdin");
    }
}

#[tokio::test]
async fn plan_limits_caches_until_refreshed() {
    use std::sync::atomic::{AtomicU32, Ordering};

    struct CountingHarness {
        calls: Arc<AtomicU32>,
    }

    impl Harness for CountingHarness {
        fn id(&self) -> HarnessId {
            HarnessId("counting".into())
        }
        fn capabilities(&self) -> loft_harness::Capabilities {
            Default::default()
        }
        fn open_session(
            &self,
            _cfg: loft_harness::SessionConfig,
        ) -> anyhow::Result<loft_harness::SessionHandle> {
            anyhow::bail!("unused")
        }
        fn plan_limits(
            &self,
            _env: &HashMap<String, String>,
            _binary: Option<PathBuf>,
        ) -> anyhow::Result<Option<serde_json::Value>> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            Ok(Some(serde_json::json!({ "call": n })))
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let calls = Arc::new(AtomicU32::new(0));
    let core = Core::new(
        Store::open(&dir.path().join("db.sqlite")).unwrap(),
        vec![
            Arc::new(FakeHarness),
            Arc::new(CountingHarness {
                calls: calls.clone(),
            }),
        ],
        CoreOptions::default(),
    );
    let ask = |refresh| Request::PlanLimits {
        harness: HarnessId("counting".into()),
        refresh,
    };
    let Response::AgentInfo { info: first } = core.handle(ask(false)).await.unwrap() else {
        panic!()
    };
    let Response::AgentInfo { info: second } = core.handle(ask(false)).await.unwrap() else {
        panic!()
    };
    let Response::AgentInfo { info: third } = core.handle(ask(true)).await.unwrap() else {
        panic!()
    };
    assert_eq!(first["call"], 1);
    assert_eq!(second["call"], 1, "cached answer reused");
    assert_eq!(third["call"], 2, "refresh bypasses cache");
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    // Harnesses without plan limits return Unsupported.
    let err = core
        .handle(Request::PlanLimits {
            harness: HarnessId(HarnessId::FAKE.into()),
            refresh: false,
        })
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Unsupported);
}

/// However many ask at once, or how often it fails: one of its programs runs.
/// And none of an agent that is turned off.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_is_started_once_for_its_limits() {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::task::Poll;

    #[derive(Clone)]
    struct Held {
        calls: Arc<AtomicU32>,
        go: Arc<tokio::sync::Semaphore>,
    }

    impl Harness for Held {
        fn id(&self) -> HarnessId {
            HarnessId(HarnessId::CODEX.into())
        }
        fn capabilities(&self) -> loft_harness::Capabilities {
            Default::default()
        }
        fn open_session(
            &self,
            _cfg: loft_harness::SessionConfig,
        ) -> anyhow::Result<loft_harness::SessionHandle> {
            anyhow::bail!("unused")
        }
        fn plan_limits(
            &self,
            _env: &HashMap<String, String>,
            _binary: Option<PathBuf>,
        ) -> anyhow::Result<Option<serde_json::Value>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            drop(tokio::runtime::Handle::current().block_on(self.go.acquire())?);
            anyhow::bail!("nobody answers")
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let held = Held {
        calls: Arc::default(),
        go: Arc::new(tokio::sync::Semaphore::new(0)),
    };
    let core = |name: &str, options| {
        let store = Store::open(&dir.path().join(name)).unwrap();
        Core::new(store, vec![Arc::new(held.clone())], options)
    };
    let ask = Request::PlanLimits {
        harness: HarnessId(HarnessId::CODEX.into()),
        refresh: false,
    };

    let mut off = CoreOptions::default();
    off.config.harness.codex.enabled = false;
    let err = core("off", off).handle(ask.clone()).await.unwrap_err();
    assert_eq!(err.message, "this agent is turned off");
    assert_eq!(held.calls.load(Ordering::SeqCst), 0);

    let core = core("on", CoreOptions::default());
    let mut asked: Vec<_> = (0..3).map(|_| Box::pin(core.handle(ask.clone()))).collect();
    // All of them wait, on the program or on each other, before it ends.
    while held.calls.load(Ordering::SeqCst) == 0 {
        for one in &mut asked {
            let once = |cx: &mut std::task::Context<'_>| Poll::Ready(one.as_mut().poll(cx));
            assert!(std::future::poll_fn(once).await.is_pending());
        }
        tokio::task::yield_now().await;
    }
    held.go.add_permits(1);
    for one in asked {
        let err = one.await.unwrap_err();
        assert_eq!(err.code, ErrorCode::Harness);
    }
    assert_eq!(held.calls.load(Ordering::SeqCst), 1);

    // Its turn lasts as long as the program, also when nobody waits for it.
    held.go.forget_permits(1);
    let codex = HarnessId(HarnessId::CODEX.into());
    let mut left = Box::pin(core.handle(ask));
    while held.calls.load(Ordering::SeqCst) == 1 {
        let once = |cx: &mut std::task::Context<'_>| Poll::Ready(left.as_mut().poll(cx));
        assert!(std::future::poll_fn(once).await.is_pending());
        tokio::task::yield_now().await;
    }
    drop(left);
    let mut next = Box::pin(core.plan_use.start(&codex));
    let once = |cx: &mut std::task::Context<'_>| Poll::Ready(next.as_mut().poll(cx));
    assert!(std::future::poll_fn(once).await.is_pending());
    held.go.add_permits(1);
    next.await;
}

#[tokio::test]
async fn nothing_is_kept_of_an_agent_that_doesn_t_exist() {
    let dir = tempfile::tempdir().unwrap();
    let core = Core::new(
        Store::open(&dir.path().join("db")).unwrap(),
        vec![Arc::new(FakeHarness)],
        CoreOptions::default(),
    );
    let ask = Request::PlanLimits {
        harness: HarnessId("nobody".into()),
        refresh: true,
    };
    let err = core.handle(ask).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::BadRequest);
    assert!(lock(&core.plan_limits).is_empty());
}

/// The fake agent, as several.
struct Named(&'static str);

impl Harness for Named {
    fn id(&self) -> HarnessId {
        HarnessId(self.0.into())
    }
    fn capabilities(&self) -> loft_harness::Capabilities {
        FakeHarness.capabilities()
    }
    fn open_session(
        &self,
        cfg: loft_harness::SessionConfig,
    ) -> anyhow::Result<loft_harness::SessionHandle> {
        FakeHarness.open_session(cfg)
    }
}

#[tokio::test]
async fn a_whole_chat_s_count_is_kept_only_of_a_chat_one_agent_did() {
    let dir = tempfile::tempdir().unwrap();
    let agents = [HarnessId::FAKE, "other"].map(|id| Arc::new(Named(id)) as Arc<dyn Harness>);
    let core = Core::new(
        Store::open(&dir.path().join("db.sqlite")).unwrap(),
        agents.into(),
        CoreOptions::default(),
    );
    // The first message's agent, what it says it used, and the whole count kept of that.
    use serde_json::json;
    let says = |reply: u64, whole: u64| {
        let whole = json!({ "tokens": { "total": whole }, "cost_usd": 0.5 });
        format!(
            "used:{}",
            json!({ "reply": { "total": reply }, "whole": whole })
        )
    };
    let nothing = "hello".to_owned();
    for (name, turns) in [
        (
            "one agent",
            vec![
                (HarnessId::FAKE, says(5, 5), Some(5)),
                (HarnessId::FAKE, says(6, 11), Some(11)),
            ],
        ),
        (
            "a silent one first",
            vec![
                ("other", nothing.clone(), None),
                (HarnessId::FAKE, says(5, 5), None),
            ],
        ),
        (
            "a silent one between",
            vec![
                (HarnessId::FAKE, says(5, 5), Some(5)),
                ("other", nothing.clone(), None),
                (HarnessId::FAKE, says(6, 11), None),
                (HarnessId::FAKE, says(6, 17), None),
            ],
        ),
    ] {
        let thread = new_thread(&core, dir.path()).await.id;
        for (nth, (agent, text, kept)) in turns.into_iter().enumerate() {
            let harness = HarnessId(agent.into());
            if thread_snapshot(&core, &thread).0.harness != harness {
                let to = Request::SetThreadHarness {
                    thread_id: thread.clone(),
                    harness,
                    model: None,
                    effort: None,
                };
                core.handle(to).await.unwrap();
            }
            let send = Request::SendMessage {
                thread_id: thread.clone(),
                text,
                attachments: vec![],
            };
            core.handle(send).await.unwrap();
            wait_for(&core, &thread, |t, turns| {
                turns.len() == nth + 1 && turn_done(t, turns)
            })
            .await;
            let (now, turns, ..) = thread_snapshot(&core, &thread);
            let used = loft_protocol::ChatUse::of(&turns);
            assert_eq!(
                used.whole.map(|tokens| tokens.total),
                kept,
                "{name}, turn {nth}"
            );
            assert_eq!(used.cost_usd, kept.map(|_| 0.5), "{name}, turn {nth}");
            if kept.is_some() {
                let usage = turns.last().unwrap().usage.as_ref().unwrap();
                let of = &usage.whole.as_ref().unwrap().conversation;
                assert!(of.is_some() && *of == now.native_session_id, "{of:?}");
            }
        }
    }
}

#[tokio::test]
async fn list_models_caches_until_refreshed() {
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

    struct CountingModelsHarness {
        calls: Arc<AtomicU32>,
        fail_next: Arc<AtomicBool>,
    }

    impl Harness for CountingModelsHarness {
        fn id(&self) -> HarnessId {
            HarnessId("counting-models".into())
        }
        fn capabilities(&self) -> loft_harness::Capabilities {
            Default::default()
        }
        fn open_session(
            &self,
            _cfg: loft_harness::SessionConfig,
        ) -> anyhow::Result<loft_harness::SessionHandle> {
            anyhow::bail!("unused")
        }
        fn list_models(
            &self,
            _env: &HashMap<String, String>,
            _binary: Option<PathBuf>,
        ) -> anyhow::Result<loft_harness::Offered> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            if self.fail_next.swap(false, Ordering::SeqCst) {
                anyhow::bail!("cli unreachable");
            }
            let model = loft_protocol::ModelInfo {
                id: format!("model-v{n}"),
                display_name: format!("Model v{n}"),
                is_default: true,
                ..Default::default()
            };
            Ok(loft_harness::Offered {
                models: vec![model],
                modes: Vec::new(),
            })
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let calls = Arc::new(AtomicU32::new(0));
    let fail_next = Arc::new(AtomicBool::new(false));
    let core = Core::new(
        Store::open(&dir.path().join("db.sqlite")).unwrap(),
        vec![
            Arc::new(FakeHarness),
            Arc::new(CountingModelsHarness {
                calls: calls.clone(),
                fail_next: fail_next.clone(),
            }),
        ],
        CoreOptions::default(),
    );
    let ask = |refresh| Request::ListModels {
        harness: HarnessId("counting-models".into()),
        refresh,
    };

    let Response::Models { models: first, .. } = core.handle(ask(false)).await.unwrap() else {
        panic!()
    };
    let Response::Models { models: second, .. } = core.handle(ask(false)).await.unwrap() else {
        panic!()
    };
    assert_eq!(first[0].id, "model-v1");
    assert_eq!(second[0].id, "model-v1", "cached models reused");
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // Explicit refresh bypasses the cache and updates it for later callers.
    let Response::Models { models: third, .. } = core.handle(ask(true)).await.unwrap() else {
        panic!()
    };
    let Response::Models { models: fourth, .. } = core.handle(ask(false)).await.unwrap() else {
        panic!()
    };
    assert_eq!(third[0].id, "model-v2", "refresh picks up new models");
    assert_eq!(
        fourth[0].id, "model-v2",
        "cache updated with refreshed models"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    // A failing explicit refresh reports the error and keeps the cached list.
    fail_next.store(true, Ordering::SeqCst);
    let err = core.handle(ask(true)).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::Harness);
    let Response::Models { models: fifth, .. } = core.handle(ask(false)).await.unwrap() else {
        panic!()
    };
    assert_eq!(
        fifth[0].id, "model-v2",
        "cached models survive a failed refresh"
    );
}

/// A non-subagent background tool (such as Antigravity's backgrounded
/// `run_command`) stays `InProgress` past `TurnCompleted` while `waiting_on`
/// names it, receives its real result when it finishes, and an unsolicited
/// followup turn runs and completes cleanly.
#[tokio::test]
async fn a_background_tool_outlives_its_turn_and_wakes_an_autonomous_turn() {
    use loft_harness::{HarnessEvent, SessionCommand, SessionHandle, ToolResult};
    use tokio::sync::Mutex;

    struct BgToolHarness {
        events: Arc<Mutex<Option<loft_harness::events::EventSender>>>,
    }

    impl Harness for BgToolHarness {
        fn id(&self) -> HarnessId {
            HarnessId("bgtool".into())
        }
        fn capabilities(&self) -> loft_harness::Capabilities {
            Default::default()
        }
        fn open_session(&self, _cfg: loft_harness::SessionConfig) -> anyhow::Result<SessionHandle> {
            let (handle, mut ends) = SessionHandle::pair();
            let slot = self.events.clone();
            tokio::spawn(async move {
                *slot.lock().await = Some(ends.events.clone());
                while let Some(cmd) = ends.commands.recv().await {
                    match cmd {
                        SessionCommand::StartTurn(_) => {
                            ends.events.send(HarnessEvent::TurnStarted);
                            ends.events.send(HarnessEvent::ItemStarted {
                                native_id: "bg1".into(),
                                body: ItemBody::ToolCall {
                                    tool: "Shell".into(),
                                    tool_kind: loft_protocol::ToolKind::Command,
                                    title: "sleep 4 && echo BG_DONE".into(),
                                    input: serde_json::json!({ "command": "sleep 4 && echo BG_DONE" }),
                                    output: None,
                                    is_error: false,
                                    images: Vec::new(),
                                },
                                parent: None,
                            });
                            ends.events.send(HarnessEvent::BackgroundTasks(vec![
                                "sleep 4 && echo BG_DONE".into(),
                            ]));
                            ends.events.send(HarnessEvent::TurnCompleted {
                                status: TurnStatus::Completed,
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

    let dir = tempfile::tempdir().unwrap();
    let tx_slot: Arc<Mutex<Option<loft_harness::events::EventSender>>> = Arc::new(Mutex::new(None));
    let core = Core::new(
        Store::open(&dir.path().join("db.sqlite")).unwrap(),
        vec![Arc::new(BgToolHarness {
            events: tx_slot.clone(),
        })],
        CoreOptions::default(),
    );
    let Response::Project { project } = core
        .handle(Request::AddProject {
            path: dir.path().to_string_lossy().into_owned(),
            name: Some("p".into()),
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    let Response::Thread { thread } = core
        .handle(Request::CreateThread {
            project_id: project.id,
            harness: HarnessId("bgtool".into()),
            title: None,
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    core.handle(Request::SendMessage {
        thread_id: thread.id.clone(),
        text: "run bg".into(),
        attachments: vec![],
    })
    .await
    .unwrap();
    wait_for(&core, &thread.id, turn_done).await;

    let (thread_now, turns, items, _) = thread_snapshot(&core, &thread.id);
    assert_eq!(turns.len(), 1);
    assert!(thread_now.is_waiting());
    assert_eq!(thread_now.waiting_on, vec!["sleep 4 && echo BG_DONE"]);
    let tool = items
        .iter()
        .find(|i| matches!(&i.body, ItemBody::ToolCall { title, .. } if title == "sleep 4 && echo BG_DONE"))
        .expect("background tool item");
    assert_eq!(tool.status, ItemStatus::InProgress);

    // Background tool finishes, then an unsolicited turn runs and finishes.
    let tx = tx_slot.lock().await.clone().unwrap();
    tx.send(HarnessEvent::ItemCompleted {
        native_id: "bg1".into(),
        body: None,
        tool_result: Some(ToolResult {
            output: "BG_DONE".into(),
            is_error: false,
            images: Vec::new(),
        }),
        status: ItemStatus::Completed,
    });
    tx.send(HarnessEvent::BackgroundTasks(vec![]));
    wait_for(&core, &thread.id, |t, _| t.waiting_on.is_empty()).await;

    let (_, _, items, _) = thread_snapshot(&core, &thread.id);
    let tool = items.iter().find(|i| i.id == tool.id).unwrap();
    assert_eq!(tool.status, ItemStatus::Completed);
    assert!(matches!(
        &tool.body,
        ItemBody::ToolCall { output: Some(o), .. } if o == "BG_DONE"
    ));

    tx.send(HarnessEvent::TurnStarted);
    wait_for(&core, &thread.id, |t, turns| {
        t.status == ThreadStatus::Running && turns.len() == 2
    })
    .await;
    tx.send(HarnessEvent::ItemStarted {
        native_id: "m2".into(),
        body: ItemBody::AssistantMessage {
            text: "BG finished!".into(),
        },
        parent: None,
    });
    tx.send(HarnessEvent::ItemCompleted {
        native_id: "m2".into(),
        body: None,
        tool_result: None,
        status: ItemStatus::Completed,
    });
    tx.send(HarnessEvent::TurnCompleted {
        status: TurnStatus::Completed,
        usage: None,
        error: None,
    });
    wait_for(&core, &thread.id, |t, turns| {
        turns.len() == 2 && turn_done(t, turns)
    })
    .await;
}

#[tokio::test]
async fn cross_harness_handoff_full_then_delta_and_cancel_switch() {
    use loft_harness::{
        Capabilities, HandoffContext, Harness, HarnessEvent, SessionCommand, SessionConfig,
        SessionHandle,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Debug, Clone)]
    struct RecordedTurn {
        resume: Option<String>,
        text: String,
        handoff: Option<HandoffContext>,
    }

    struct RecordingHarness {
        id: &'static str,
        model: &'static str,
        inject: bool,
        opens: Arc<AtomicUsize>,
        turns: Arc<std::sync::Mutex<Vec<RecordedTurn>>>,
    }

    impl Harness for RecordingHarness {
        fn id(&self) -> HarnessId {
            HarnessId(self.id.into())
        }

        fn capabilities(&self) -> Capabilities {
            Capabilities {
                inject_history: self.inject,
                ..Default::default()
            }
        }

        fn open_session(&self, cfg: SessionConfig) -> anyhow::Result<SessionHandle> {
            let open_no = self.opens.fetch_add(1, Ordering::SeqCst) + 1;
            let (handle, mut ends) = SessionHandle::pair();
            let id = self.id;
            let model = self.model;
            let inject = self.inject;
            let resume = cfg.resume.clone();
            let session_id = resume
                .clone()
                .unwrap_or_else(|| format!("{id}-session-{open_no}"));
            let turns = self.turns.clone();
            tokio::spawn(async move {
                ends.emit(HarnessEvent::SessionReady {
                    native_session_id: session_id,
                    model: Some(model.into()),
                    slash_commands: vec![],
                    models: vec![],
                });
                let mut turn_no = 0u32;
                while let Some(cmd) = ends.commands.recv().await {
                    match cmd {
                        SessionCommand::StartTurn(input) => {
                            turn_no += 1;
                            let had_handoff = input.handoff.is_some();
                            turns.lock().unwrap().push(RecordedTurn {
                                resume: resume.clone(),
                                text: input.text.clone(),
                                handoff: input.handoff.clone(),
                            });
                            ends.emit(HarnessEvent::TurnStarted);
                            if had_handoff && inject {
                                ends.emit(HarnessEvent::HandoffDelivered { injected: true });
                            }
                            let nid = format!("{id}-m-{turn_no}");
                            ends.emit(HarnessEvent::ItemStarted {
                                native_id: nid.clone(),
                                body: ItemBody::AssistantMessage {
                                    text: String::new(),
                                },
                                parent: None,
                            });
                            ends.emit(HarnessEvent::ItemCompleted {
                                native_id: nid,
                                body: Some(ItemBody::AssistantMessage {
                                    text: format!("{id} reply: {}", input.text),
                                }),
                                tool_result: None,
                                status: ItemStatus::Completed,
                            });
                            ends.emit(HarnessEvent::TurnCompleted {
                                status: TurnStatus::Completed,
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

    let alpha_opens = Arc::new(AtomicUsize::new(0));
    let alpha_turns = Arc::new(std::sync::Mutex::new(Vec::new()));
    let beta_opens = Arc::new(AtomicUsize::new(0));
    let beta_turns = Arc::new(std::sync::Mutex::new(Vec::new()));
    let core = Core::new(
        Store::open_in_memory().unwrap(),
        vec![
            Arc::new(RecordingHarness {
                id: "alpha",
                model: "alpha-1",
                inject: false,
                opens: alpha_opens.clone(),
                turns: alpha_turns.clone(),
            }),
            Arc::new(RecordingHarness {
                id: "beta",
                model: "beta-1",
                inject: true,
                opens: beta_opens.clone(),
                turns: beta_turns.clone(),
            }),
        ],
        CoreOptions {
            flush_interval: Duration::from_millis(20),
            ..Default::default()
        },
    );
    let dir = tempfile::tempdir().unwrap();
    let Response::Project { project } = core
        .handle(Request::AddProject {
            path: dir.path().to_string_lossy().into_owned(),
            name: None,
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    let Response::Thread { thread } = core
        .handle(Request::CreateThread {
            project_id: project.id,
            harness: HarnessId("alpha".into()),
            title: None,
        })
        .await
        .unwrap()
    else {
        panic!()
    };

    // Turn 1 on alpha.
    core.handle(Request::SendMessage {
        thread_id: thread.id.clone(),
        text: "Implement feature X".into(),
        attachments: vec![],
    })
    .await
    .unwrap();
    wait_for(&core, &thread.id, turn_done).await;
    assert_eq!(alpha_opens.load(Ordering::SeqCst), 1);

    // Browse to beta and immediately switch back to alpha before sending:
    // no handoff and no session restart.
    core.handle(Request::SetThreadHarness {
        thread_id: thread.id.clone(),
        harness: HarnessId("beta".into()),
        model: None,
        effort: None,
    })
    .await
    .unwrap();
    core.handle(Request::SetThreadHarness {
        thread_id: thread.id.clone(),
        harness: HarnessId("alpha".into()),
        model: None,
        effort: None,
    })
    .await
    .unwrap();
    assert_eq!(beta_opens.load(Ordering::SeqCst), 0);
    let (_, _, items, _) = thread_snapshot(&core, &thread.id);
    assert!(
        !items
            .iter()
            .any(|i| matches!(i.body, ItemBody::Handoff { .. }))
    );

    // Switch to beta and send Turn 2 -> Full handoff, native injection.
    core.handle(Request::SetThreadHarness {
        thread_id: thread.id.clone(),
        harness: HarnessId("beta".into()),
        model: None,
        effort: None,
    })
    .await
    .unwrap();
    core.handle(Request::SendMessage {
        thread_id: thread.id.clone(),
        text: "Add unit tests".into(),
        attachments: vec![],
    })
    .await
    .unwrap();
    wait_for(&core, &thread.id, |t, turns| {
        turns.len() == 2 && turn_done(t, turns)
    })
    .await;

    {
        let recorded = beta_turns.lock().unwrap();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].resume, None);
        assert_eq!(recorded[0].text, "Add unit tests");
        let h = recorded[0].handoff.as_ref().expect("full handoff");
        assert!(h.header.contains("full conversation"), "{}", h.header);
        assert!(h.inline.contains("Implement feature X"), "{}", h.inline);
        assert!(h.inline.contains("alpha reply: Implement feature X"));
    }
    let (_, turns, items, _) = thread_snapshot(&core, &thread.id);
    assert_eq!(turns[0].harness, Some(HarnessId("alpha".into())));
    assert_eq!(turns[1].harness, Some(HarnessId("beta".into())));
    let handoff_pos = items
        .iter()
        .position(|i| matches!(i.body, ItemBody::Handoff { .. }))
        .expect("handoff item");
    let user2_pos = items
        .iter()
        .position(
            |i| matches!(&i.body, ItemBody::UserMessage { text, .. } if text == "Add unit tests"),
        )
        .expect("user2 item");
    assert!(handoff_pos < user2_pos, "handoff precedes user bubble");
    let ItemBody::Handoff {
        from_harness,
        to_harness,
        strategy,
        selected_items,
        omitted_items,
        delivery,
        ..
    } = &items[handoff_pos].body
    else {
        panic!()
    };
    assert_eq!(from_harness.as_str(), "alpha");
    assert_eq!(to_harness.as_str(), "beta");
    assert_eq!(*strategy, loft_protocol::HandoffStrategy::Full);
    assert_eq!(*selected_items, 2);
    assert_eq!(*omitted_items, 0);
    assert_eq!(*delivery, Some(loft_protocol::HandoffDelivery::Injected));
    assert_eq!(items[handoff_pos].status, ItemStatus::Completed);

    // Switch BACK to alpha and send Turn 3 -> resumes alpha-session-1 with Delta handoff!
    core.handle(Request::SetThreadHarness {
        thread_id: thread.id.clone(),
        harness: HarnessId("alpha".into()),
        model: None,
        effort: None,
    })
    .await
    .unwrap();
    core.handle(Request::SendMessage {
        thread_id: thread.id.clone(),
        text: "Update docs".into(),
        attachments: vec![],
    })
    .await
    .unwrap();
    wait_for(&core, &thread.id, |t, turns| {
        turns.len() == 3 && turn_done(t, turns)
    })
    .await;

    {
        let recorded = alpha_turns.lock().unwrap();
        assert_eq!(recorded.len(), 2);
        assert_eq!(recorded[1].resume.as_deref(), Some("alpha-session-1"));
        let h = recorded[1].handoff.as_ref().expect("delta handoff");
        assert!(
            h.header.contains("delta since your last turn"),
            "{}",
            h.header
        );
        assert!(h.inline.contains("Add unit tests"), "{}", h.inline);
        assert!(h.inline.contains("beta reply: Add unit tests"));
        assert!(
            !h.inline.contains("Implement feature X"),
            "delta should not repeat Turn 1: {}",
            h.inline
        );
    }
    let (_, _, items, _) = thread_snapshot(&core, &thread.id);
    let handoffs: Vec<_> = items
        .iter()
        .filter(|i| matches!(i.body, ItemBody::Handoff { .. }))
        .collect();
    assert_eq!(handoffs.len(), 2);
    assert!(matches!(
        &handoffs[1].body,
        ItemBody::Handoff {
            from_harness,
            to_harness,
            strategy: loft_protocol::HandoffStrategy::Delta,
            delivery: Some(loft_protocol::HandoffDelivery::Inline),
            ..
        } if from_harness.as_str() == "beta" && to_harness.as_str() == "alpha"
    ));
}

#[tokio::test]
async fn cross_harness_handoff_slash_defer_clear_boundary_and_retry_after_failure() {
    use loft_harness::{
        Capabilities, HandoffContext, Harness, HarnessEvent, SessionCommand, SessionConfig,
        SessionHandle,
    };
    use std::sync::atomic::{AtomicBool, Ordering};

    type SeenTurns = Arc<std::sync::Mutex<Vec<(Option<String>, String, Option<HandoffContext>)>>>;

    struct FlakyHarness {
        id: &'static str,
        fail_next: Arc<AtomicBool>,
        seen: SeenTurns,
    }

    impl Harness for FlakyHarness {
        fn id(&self) -> HarnessId {
            HarnessId(self.id.into())
        }

        fn capabilities(&self) -> Capabilities {
            Capabilities::default()
        }

        fn open_session(&self, cfg: SessionConfig) -> anyhow::Result<SessionHandle> {
            let (handle, mut ends) = SessionHandle::pair();
            let id = self.id;
            let resume = cfg.resume.clone();
            let fail_next = self.fail_next.clone();
            let seen = self.seen.clone();
            let session_id = resume
                .clone()
                .unwrap_or_else(|| format!("{id}-{}", uuid::Uuid::new_v4()));
            tokio::spawn(async move {
                ends.emit(HarnessEvent::SessionReady {
                    native_session_id: session_id,
                    model: Some(format!("{id}-m")),
                    slash_commands: vec![],
                    models: vec![],
                });
                let mut n = 0u32;
                while let Some(cmd) = ends.commands.recv().await {
                    match cmd {
                        SessionCommand::StartTurn(input) => {
                            n += 1;
                            seen.lock().unwrap().push((
                                resume.clone(),
                                input.text.clone(),
                                input.handoff.clone(),
                            ));
                            if fail_next.swap(false, Ordering::SeqCst) {
                                ends.emit(HarnessEvent::TurnCompleted {
                                    status: TurnStatus::Failed,
                                    usage: None,
                                    error: Some("auth required".into()),
                                });
                                continue;
                            }
                            ends.emit(HarnessEvent::TurnStarted);
                            let nid = format!("{id}-{n}");
                            ends.emit(HarnessEvent::ItemStarted {
                                native_id: nid.clone(),
                                body: ItemBody::AssistantMessage {
                                    text: String::new(),
                                },
                                parent: None,
                            });
                            ends.emit(HarnessEvent::ItemCompleted {
                                native_id: nid,
                                body: Some(ItemBody::AssistantMessage {
                                    text: format!("{id}: {}", input.text),
                                }),
                                tool_result: None,
                                status: ItemStatus::Completed,
                            });
                            ends.emit(HarnessEvent::TurnCompleted {
                                status: TurnStatus::Completed,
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

    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("db.sqlite");
    let a_seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let b_seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let b_fail = Arc::new(AtomicBool::new(true));

    let make_core = |a_seen: Arc<_>, b_seen: Arc<_>, b_fail: Arc<_>| {
        Core::new(
            Store::open(&db).unwrap(),
            vec![
                Arc::new(FlakyHarness {
                    id: "a",
                    fail_next: Arc::new(AtomicBool::new(false)),
                    seen: a_seen,
                }),
                Arc::new(FlakyHarness {
                    id: "b",
                    fail_next: b_fail,
                    seen: b_seen,
                }),
            ],
            CoreOptions {
                flush_interval: Duration::from_millis(20),
                ..Default::default()
            },
        )
    };

    let core = make_core(a_seen.clone(), b_seen.clone(), b_fail.clone());
    let Response::Project { project } = core
        .handle(Request::AddProject {
            path: dir.path().to_string_lossy().into_owned(),
            name: None,
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    let Response::Thread { thread } = core
        .handle(Request::CreateThread {
            project_id: project.id,
            harness: HarnessId("a".into()),
            title: None,
        })
        .await
        .unwrap()
    else {
        panic!()
    };

    // Turn 1 on `a`.
    core.handle(Request::SendMessage {
        thread_id: thread.id.clone(),
        text: "Old secret context".into(),
        attachments: vec![],
    })
    .await
    .unwrap();
    wait_for(&core, &thread.id, turn_done).await;

    // Switch to `b`, send `/status` -> slash command defers handoff.
    core.handle(Request::SetThreadHarness {
        thread_id: thread.id.clone(),
        harness: HarnessId("b".into()),
        model: None,
        effort: None,
    })
    .await
    .unwrap();
    // Temporarily don't fail `/status`.
    b_fail.store(false, Ordering::SeqCst);
    core.handle(Request::SendMessage {
        thread_id: thread.id.clone(),
        text: "/status".into(),
        attachments: vec![],
    })
    .await
    .unwrap();
    wait_for(&core, &thread.id, |t, turns| {
        turns.len() == 2 && turn_done(t, turns)
    })
    .await;
    assert!(
        b_seen.lock().unwrap()[0].2.is_none(),
        "slash defers handoff"
    );

    // Next normal message fails on `b` -> handoff marked Failed, not lost.
    b_fail.store(true, Ordering::SeqCst);
    core.handle(Request::SendMessage {
        thread_id: thread.id.clone(),
        text: "Continue".into(),
        attachments: vec![],
    })
    .await
    .unwrap();
    wait_for(&core, &thread.id, |t, turns| {
        turns.len() == 3 && turn_done(t, turns)
    })
    .await;
    let (_, turns, items, _) = thread_snapshot(&core, &thread.id);
    assert_eq!(turns[2].status, TurnStatus::Failed);
    let failed_h = items
        .iter()
        .find(|i| matches!(i.body, ItemBody::Handoff { .. }))
        .expect("failed handoff row");
    assert_eq!(failed_h.status, ItemStatus::Failed);

    // Restart daemon and retry on `b` -> handoff still delivers!
    core.shutdown().await;
    let core = make_core(a_seen.clone(), b_seen.clone(), b_fail.clone());
    core.handle(Request::SendMessage {
        thread_id: thread.id.clone(),
        text: "Continue".into(),
        attachments: vec![],
    })
    .await
    .unwrap();
    wait_for(&core, &thread.id, |t, turns| {
        turns.len() == 4 && turn_done(t, turns)
    })
    .await;
    let last_b = b_seen.lock().unwrap().last().cloned().unwrap();
    let delivered = last_b.2.expect("handoff retried after restart");
    assert!(delivered.inline.contains("Old secret context"));

    // `/clear` on `b`, then fresh topic on `b`, then switch back to `a`:
    // `a` must start a fresh session (no resume of pre-clear session) and
    // only receive post-clear turns!
    core.handle(Request::SendMessage {
        thread_id: thread.id.clone(),
        text: "/clear".into(),
        attachments: vec![],
    })
    .await
    .unwrap();
    wait_for(&core, &thread.id, |t, turns| {
        turns.len() == 5 && turn_done(t, turns)
    })
    .await;
    core.handle(Request::SendMessage {
        thread_id: thread.id.clone(),
        text: "Fresh topic".into(),
        attachments: vec![],
    })
    .await
    .unwrap();
    wait_for(&core, &thread.id, |t, turns| {
        turns.len() == 6 && turn_done(t, turns)
    })
    .await;
    core.handle(Request::SetThreadHarness {
        thread_id: thread.id.clone(),
        harness: HarnessId("a".into()),
        model: None,
        effort: None,
    })
    .await
    .unwrap();
    core.handle(Request::SendMessage {
        thread_id: thread.id.clone(),
        text: "Summarize fresh".into(),
        attachments: vec![],
    })
    .await
    .unwrap();
    wait_for(&core, &thread.id, |t, turns| {
        turns.len() == 7 && turn_done(t, turns)
    })
    .await;

    let last_a = a_seen.lock().unwrap().last().cloned().unwrap();
    assert_eq!(
        last_a.0, None,
        "pre-clear native session must not be resumed after /clear"
    );
    let h = last_a.2.expect("post-clear full handoff");
    assert!(h.header.contains("full conversation"), "{}", h.header);
    assert!(h.inline.contains("Fresh topic"), "{}", h.inline);
    assert!(
        !h.inline.contains("Old secret context"),
        "pre-clear context must not leak across /clear: {}",
        h.inline
    );
    core.shutdown().await;
}

#[tokio::test]
async fn set_thread_harness_is_rejected_while_turn_is_running() {
    let f = fixture();
    let work = tempfile::tempdir().unwrap();
    let thread = new_thread(&f.core, work.path()).await;
    f.core
        .handle(Request::SendMessage {
            thread_id: thread.id.clone(),
            text: "slow task".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_for(&f.core, &thread.id, |t, _| {
        t.status == ThreadStatus::Running
    })
    .await;
    let err = f
        .core
        .handle(Request::SetThreadHarness {
            thread_id: thread.id.clone(),
            harness: HarnessId(HarnessId::FAKE.into()),
            model: None,
            effort: None,
        })
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Conflict);
    let _ = f
        .core
        .handle(Request::Interrupt {
            thread_id: thread.id.clone(),
        })
        .await;
    wait_for(&f.core, &thread.id, turn_done).await;
}

#[tokio::test]
async fn automation_reuse_thread_appends_turns_to_same_thread() {
    use loft_protocol::{AutomationSpec, Schedule};
    let f = fixture();
    let project = new_thread(&f.core, f._dir.path()).await.project_id;
    let Response::Automation { automation } = f
        .core
        .handle(Request::SaveAutomation {
            id: None,
            spec: AutomationSpec {
                name: "Persistent check".into(),
                prompt: "run check".into(),
                project_id: project,
                schedule: Schedule::Interval { minutes: 60 },
                enabled: false,
                harness: Some(HarnessId(HarnessId::FAKE.into())),
                model: None,
                effort: None,
                permission_mode: Some(PermissionMode::FullAccess),
                worktree: false,
                reuse_thread: true,
            },
            from: None,
        })
        .await
        .unwrap()
    else {
        panic!("expected automation");
    };

    let Response::Thread { thread: first } = f
        .core
        .handle(Request::RunAutomation {
            id: automation.id.clone(),
        })
        .await
        .unwrap()
    else {
        panic!("expected thread");
    };
    wait_for(&f.core, &first.id, turn_done).await;

    let Response::Thread { thread: second } = f
        .core
        .handle(Request::RunAutomation {
            id: automation.id.clone(),
        })
        .await
        .unwrap()
    else {
        panic!("expected thread");
    };
    wait_for(&f.core, &second.id, turn_done).await;

    assert_eq!(first.id, second.id);
    let turns = f.core.with_store(|s| s.turns(&first.id)).unwrap();
    assert_eq!(turns.len(), 2);
}

/// Outside projects another agent goes on in a chat of its own, which takes the place of the one before.
#[tokio::test]
async fn an_automation_goes_on_in_the_chat_that_took_over() {
    let f = fixture();
    let harness = HarnessId(HarnessId::FAKE.into());
    let chat = Request::CreateChat {
        harness: harness.clone(),
        folder: None,
        own_copy: false,
    };
    let Ok(Response::Thread { thread: chat }) = f.core.handle(chat).await else {
        panic!("no chat");
    };
    let spec = serde_json::json!({
        "name": "Check", "prompt": "check", "project_id": chat.project_id, "harness": harness,
        "schedule": { "kind": "interval", "minutes": 60 }, "enabled": false, "worktree": false,
        "reuse_thread": true,
    });
    let save = Request::SaveAutomation {
        id: None,
        spec: serde_json::from_value(spec).unwrap(),
        from: None,
    };
    let Ok(Response::Automation { automation }) = f.core.handle(save).await else {
        panic!("no automation");
    };
    let runs_in = async || {
        let id = automation.id.clone();
        let ran = f.core.handle(Request::RunAutomation { id }).await;
        let Ok(Response::Thread { thread }) = ran else {
            panic!("{ran:?}");
        };
        wait_for(&f.core, &thread.id, turn_done).await;
        thread.id
    };
    let first = runs_in().await;
    let next = ThreadId::new();
    let fork = f
        .core
        .fork_thread(next.clone(), &first, None, true, None)
        .await;
    fork.unwrap();
    assert_eq!(runs_in().await, first);
    f.core.device_went_on(&first, &next).await.unwrap();

    // While that one is at work, no run is due in it. (It counts as the last one's, which is put away.)
    f.core
        .handle(Request::SendMessage {
            thread_id: next.clone(),
            text: "approve".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_for(&f.core, &next, |t, _| {
        t.status == ThreadStatus::WaitingApproval
    })
    .await;
    let mut due = automation_of(&f.core, &automation.id);
    assert_eq!(due.last_thread_id.as_ref(), Some(&first));
    due.spec.enabled = true;
    due.next_run_at_ms = Some(now_ms() - 1);
    let is_due = Event::AutomationUpdated { automation: due };
    f.core.commit(vec![is_due]).unwrap();
    f.core.run_due().await;
    let skipped = automation_of(&f.core, &automation.id);
    let why = "Skipped a run: the last one was still going";
    assert_eq!(skipped.last_error.as_deref(), Some(why));
    f.core
        .handle(Request::Interrupt {
            thread_id: next.clone(),
        })
        .await
        .unwrap();
    wait_for(&f.core, &next, |t, _| t.status == ThreadStatus::Idle).await;
    assert_eq!(runs_in().await, next);
}

#[tokio::test]
async fn prompts_save_list_and_delete_round_trip() {
    use loft_protocol::PromptScope;
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let core = Core::new(
        Store::open(&dir.path().join("db.sqlite")).unwrap(),
        vec![Arc::new(FakeHarness)],
        CoreOptions {
            paths: Some(Paths::new(&home)),
            chats_dir: home.join("chats"),
            scratch_dir: home.join("scratch"),
            flush_interval: Duration::from_millis(20),
            ..Default::default()
        },
    );
    let work = tempfile::tempdir().unwrap();
    let thread = new_thread(&core, work.path()).await;

    let Response::Prompts { prompts } = core
        .handle(Request::SavePrompt {
            project_id: Some(thread.project_id.clone()),
            scope: PromptScope::Project,
            id: String::new(),
            name: "Security Audit".into(),
            description: "Check endpoints".into(),
            body: "Inspect every route.".into(),
        })
        .await
        .unwrap()
    else {
        panic!("expected prompts");
    };
    assert_eq!(prompts.len(), 1);
    assert_eq!(prompts[0].id, "security-audit");
    assert_eq!(prompts[0].scope, PromptScope::Project);

    let Response::Prompts { prompts } = core
        .handle(Request::SavePrompt {
            project_id: Some(thread.project_id.clone()),
            scope: PromptScope::User,
            id: "global-review".into(),
            name: "Global Review".into(),
            description: String::new(),
            body: "Review carefully.".into(),
        })
        .await
        .unwrap()
    else {
        panic!("expected prompts");
    };
    assert_eq!(prompts.len(), 2);

    let Response::Prompts { prompts } = core
        .handle(Request::DeletePrompt {
            project_id: Some(thread.project_id.clone()),
            scope: PromptScope::Project,
            id: "security-audit".into(),
        })
        .await
        .unwrap()
    else {
        panic!("expected prompts");
    };
    assert_eq!(prompts.len(), 1);
    assert_eq!(prompts[0].id, "global-review");
}

#[tokio::test]
async fn git_file_action_stages_unstages_and_discards() {
    use loft_protocol::GitFileActionKind;
    let f = fixture();
    let work = tempfile::tempdir().unwrap();
    let p = work.path();
    let run_git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .current_dir(p)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{:?}", out);
    };
    run_git(&["init", "-q"]);
    run_git(&["config", "user.email", "t@e.com"]);
    run_git(&["config", "user.name", "Test"]);
    std::fs::write(p.join("a.txt"), "one\n").unwrap();
    run_git(&["add", "a.txt"]);
    run_git(&["commit", "-q", "-m", "init"]);

    let thread = new_thread(&f.core, p).await;
    std::fs::write(p.join("a.txt"), "two\n").unwrap();

    f.core
        .handle(Request::GitFileAction {
            thread_id: thread.id.clone(),
            path: "a.txt".into(),
            action: GitFileActionKind::Stage,
        })
        .await
        .unwrap();
    f.core
        .handle(Request::GitFileAction {
            thread_id: thread.id.clone(),
            path: "a.txt".into(),
            action: GitFileActionKind::Unstage,
        })
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(p.join("a.txt")).unwrap(), "two\n");

    f.core
        .handle(Request::GitFileAction {
            thread_id: thread.id.clone(),
            path: "a.txt".into(),
            action: GitFileActionKind::Discard,
        })
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(p.join("a.txt")).unwrap(), "one\n");

    // Path traversal is rejected.
    let err = f
        .core
        .handle(Request::GitFileAction {
            thread_id: thread.id.clone(),
            path: "../escape.txt".into(),
            action: GitFileActionKind::Discard,
        })
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::BadRequest);
}

/// A core whose files are kept in `home`, as the daemon's are.
fn core_in(home: &std::path::Path) -> Arc<Core> {
    let paths = Paths::new(home);
    paths.ensure_dirs().unwrap();
    Core::new(
        Store::open(&home.join("db.sqlite")).unwrap(),
        vec![Arc::new(FakeHarness)],
        CoreOptions {
            paths: Some(paths),
            ..Default::default()
        },
    )
}

/// The commands `RunVerify` wants allowed; empty when it ran.
pub(crate) async fn verify_asks(
    core: &Arc<Core>,
    thread: &Thread,
    check: Option<&str>,
) -> Vec<String> {
    let answer = core
        .handle(Request::RunVerify {
            thread_id: thread.id.clone(),
            check: check.map(str::to_owned),
        })
        .await
        .unwrap();
    match answer {
        Response::VerifyAsk { checks } => {
            assert!(!checks.is_empty(), "nothing to ask about");
            checks.into_iter().map(|c| c.command).collect()
        }
        Response::VerifyResults { results } => {
            assert!(results.iter().all(|r| r.passed), "{results:?}");
            vec![]
        }
        other => panic!("{other:?}"),
    }
}

async fn allow(core: &Arc<Core>, project: &ProjectId, commands: &[&str]) {
    core.handle(Request::AllowCommands {
        project_id: project.clone(),
        thread_id: None,
        commands: commands.iter().map(|&c| c.to_owned()).collect(),
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_projects_checks_run_only_once_the_person_allowed_their_commands() {
    let home = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let p = work.path();
    std::fs::create_dir_all(p.join(".aere-agents")).unwrap();
    let config = |checks: &[(&str, &str)]| {
        let text: String = checks
            .iter()
            .map(|(name, command)| format!("[[verify]]\nname = '{name}'\ncommand = '{command}'\n"))
            .collect();
        std::fs::write(p.join(".aere-agents/config.toml"), text).unwrap();
    };
    let (one, two) = ("echo x>one.txt", "echo x>two.txt");
    config(&[("One", one), ("Two", two)]);
    let core = core_in(home.path());
    let thread = new_thread(&core, p).await;
    let project = thread.project_id.clone();

    // Nothing runs before the answer, not even the check already allowed.
    assert_eq!(verify_asks(&core, &thread, None).await, [one, two]);
    allow(&core, &project, &[one]).await;
    assert_eq!(verify_asks(&core, &thread, None).await, [two]);
    assert!(!p.join("one.txt").exists() && !p.join("two.txt").exists());

    // The allowed one alone runs.
    assert!(verify_asks(&core, &thread, Some("One")).await.is_empty());
    assert!(p.join("one.txt").exists() && !p.join("two.txt").exists());
    allow(&core, &project, &[two]).await;
    assert!(verify_asks(&core, &thread, None).await.is_empty());
    assert!(p.join("two.txt").exists());

    // Another command under the same name asks again, however close.
    let changed = "echo x >two.txt";
    config(&[("One", one), ("Two", changed)]);
    assert_eq!(verify_asks(&core, &thread, None).await, [changed]);
    config(&[("One", one), ("Two", two)]);

    // Another project's yes doesn't count.
    let other_work = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(other_work.path().join(".aere-agents")).unwrap();
    std::fs::copy(
        p.join(".aere-agents/config.toml"),
        other_work.path().join(".aere-agents/config.toml"),
    )
    .unwrap();
    let other = new_thread(&core, other_work.path()).await;
    assert_eq!(verify_asks(&core, &other, None).await, [one, two]);

    // The answer outlives the daemon.
    core.shutdown().await;
    drop(core);
    let core = core_in(home.path());
    assert!(verify_asks(&core, &thread, None).await.is_empty());
    assert_eq!(verify_asks(&core, &other, None).await, [one, two]);
    core.shutdown().await;
    drop(core);

    // A file that can't be read allows nothing.
    std::fs::write(home.path().join("private/commands-allowed.json"), "{").unwrap();
    let core = core_in(home.path());
    assert_eq!(verify_asks(&core, &thread, None).await, [one, two]);
}

#[tokio::test]
async fn an_action_says_whether_the_person_allowed_its_command() {
    let home = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(work.path().join(".aere-agents")).unwrap();
    std::fs::write(
        work.path().join(".aere-agents/config.toml"),
        "[[actions]]\nname = 'Dev'\ncommand = 'npm run dev'\n\
         [[actions]]\nname = 'Test'\ncommand = 'npm test'\n",
    )
    .unwrap();
    let core = core_in(home.path());
    let project = new_thread(&core, work.path()).await.project_id;
    let allowed = async || {
        let request = Request::ProjectActions {
            project_id: project.clone(),
            thread_id: None,
        };
        let Response::Actions { actions } = core.handle(request).await.unwrap() else {
            panic!("expected the actions");
        };
        actions.iter().map(|a| a.allowed).collect::<Vec<_>>()
    };
    assert_eq!(allowed().await, [false, false]);
    allow(&core, &project, &["npm test"]).await;
    assert_eq!(allowed().await, [false, true]);

    let nowhere = Request::AllowCommands {
        project_id: ProjectId::new(),
        thread_id: None,
        commands: vec!["npm test".into()],
    };
    let err = core.handle(nowhere).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
}

#[tokio::test]
async fn verify_checks_and_hunk_patch() {
    let f = fixture();
    let work = tempfile::tempdir().unwrap();
    let p = work.path();
    std::fs::create_dir_all(p.join(".aere-agents")).unwrap();
    std::fs::write(
        p.join(".aere-agents/config.toml"),
        "[[verify]]\nname = \"Pass\"\ncommand = \"echo ok\"\n\n[[verify]]\nname = \"Fail\"\ncommand = \"echo nope >&2; exit 2\"\n",
    )
    .unwrap();

    let run_git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .current_dir(p)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{:?}", out);
    };
    run_git(&["init", "-q"]);
    run_git(&["config", "user.email", "t@e.com"]);
    run_git(&["config", "user.name", "Test"]);
    std::fs::write(p.join("h.txt"), "a\nb\n").unwrap();
    run_git(&["add", "h.txt"]);
    run_git(&["commit", "-q", "-m", "init"]);

    let thread = new_thread(&f.core, p).await;
    let Response::VerifyChecks { checks } = f
        .core
        .handle(Request::ListVerifyChecks {
            project_id: thread.project_id.clone(),
        })
        .await
        .unwrap()
    else {
        panic!("expected VerifyChecks");
    };
    assert_eq!(checks.len(), 2);
    f.core
        .handle(Request::AllowCommands {
            project_id: thread.project_id.clone(),
            thread_id: Some(thread.id.clone()),
            commands: checks.into_iter().map(|c| c.command).collect(),
        })
        .await
        .unwrap();

    let Response::VerifyResults { results } = f
        .core
        .handle(Request::RunVerify {
            thread_id: thread.id.clone(),
            check: None,
        })
        .await
        .unwrap()
    else {
        panic!("expected VerifyResults");
    };
    assert_eq!(results.len(), 2);
    assert!(results[0].passed);
    assert_eq!(results[0].output, "ok");
    assert!(!results[1].passed);
    assert_eq!(results[1].exit_code, Some(2));
    assert!(results[1].output.contains("nope"));

    // Hunk patch apply & path traversal guard.
    std::fs::write(p.join("h.txt"), "A\nb\n").unwrap();
    let patch =
        "diff --git a/h.txt b/h.txt\n--- a/h.txt\n+++ b/h.txt\n@@ -1,2 +1,2 @@\n-a\n+A\n b\n";
    f.core
        .handle(Request::GitApplyPatch {
            thread_id: thread.id.clone(),
            patch: patch.into(),
            cached: false,
            reverse: true,
        })
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(p.join("h.txt")).unwrap(), "a\nb\n");

    let bad_patch = "--- a/../escape.txt\n+++ b/../escape.txt\n@@ -1 +1 @@\n-a\n+b\n";
    let err = f
        .core
        .handle(Request::GitApplyPatch {
            thread_id: thread.id.clone(),
            patch: bad_patch.into(),
            cached: false,
            reverse: false,
        })
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::BadRequest);
}

#[tokio::test]
async fn workspace_snapshot_dedupes_commands_and_indexed_item_pages_match() {
    let f = fixture();
    let dir = tempfile::tempdir().unwrap();
    let t1 = new_thread(&f.core, dir.path()).await;
    let t2 = new_thread(&f.core, dir.path()).await;

    // Attach slash commands to both threads of the same harness.
    let mut t1_cmd = t1.clone();
    t1_cmd.slash_commands = vec!["help".into(), "compact".into()];
    t1_cmd.updated_at_ms = 100;
    let mut t2_cmd = t2.clone();
    t2_cmd.slash_commands = vec!["help".into(), "compact".into()];
    t2_cmd.updated_at_ms = 200;
    f.core
        .commit(vec![
            Event::ThreadUpdated { thread: t1_cmd },
            Event::ThreadUpdated { thread: t2_cmd },
        ])
        .unwrap();

    // Workspace snapshot keeps commands on only the newest thread per harness.
    let Snapshot::Workspace { threads, .. } = f.core.snapshot(&Topic::Workspace).unwrap() else {
        panic!("expected Workspace snapshot");
    };
    let with_cmds: Vec<&ThreadId> = threads
        .iter()
        .filter(|t| !t.slash_commands.is_empty())
        .map(|t| &t.id)
        .collect();
    assert_eq!(with_cmds, vec![&t2.id]);

    // Thread snapshot still carries the older thread's full commands.
    let Snapshot::Thread { thread, .. } = f.core.snapshot(&Topic::Thread(t1.id.clone())).unwrap()
    else {
        panic!("expected Thread snapshot");
    };
    assert_eq!(thread.slash_commands, ["help", "compact"]);

    // Verify `load_item_page` matches `item_pages::page` when total items > WHOLE_UP_TO.
    let mut events = Vec::new();
    let mut ord = 1u64;
    let turn = loft_protocol::TurnId::new();
    let parent = ItemId::new();
    events.push(Event::ItemUpserted {
        item: Item {
            id: parent.clone(),
            thread_id: t1.id.clone(),
            turn_id: Some(turn.clone()),
            ordinal: ord,
            status: ItemStatus::Completed,
            body: ItemBody::ToolCall {
                tool: "Task".into(),
                tool_kind: loft_protocol::ToolKind::Subagent,
                title: "Subagent".into(),
                input: serde_json::json!({}),
                output: None,
                is_error: false,
                images: Vec::new(),
            },
            updated_at_ms: 10,
            parent_id: None,
            started_at_ms: None,
        },
    });
    ord += 1;
    for k in 0..1510 {
        events.push(Event::ItemUpserted {
            item: Item {
                id: ItemId::new(),
                thread_id: t1.id.clone(),
                turn_id: None,
                ordinal: ord,
                status: ItemStatus::Completed,
                body: ItemBody::AssistantMessage {
                    text: format!("step {k}"),
                },
                updated_at_ms: 10 + k as i64,
                parent_id: Some(parent.clone()),
                started_at_ms: None,
            },
        });
        ord += 1;
    }
    f.core.commit(events).unwrap();

    let (fast, full) = f
        .core
        .with_store(|s| {
            let fast = load_item_page(s, &t1.id, None)?;
            let full = item_pages::page(s.items(&t1.id)?, None);
            Ok((fast, full))
        })
        .unwrap();
    assert_eq!(fast, full);
    // Parent + last subagent message only (not all 1510 subagent items).
    assert_eq!(fast.items.len(), 2);

    // `ItemsPage::Steps` fetches all 1510 subagent items directly via index.
    let Response::Items { items, older } = f
        .core
        .thread_items(&t1.id, loft_protocol::ItemsPage::Steps { of: parent })
        .unwrap()
    else {
        panic!("expected Items");
    };
    assert!(!older);
    assert_eq!(items.len(), 1510);
}

#[tokio::test]
async fn session_uses_updated_login_env_after_cold_boot() {
    struct EnvCheckingHarness {
        seen_paths: Arc<Mutex<Vec<String>>>,
    }

    impl Harness for EnvCheckingHarness {
        fn id(&self) -> HarnessId {
            FakeHarness.id()
        }

        fn capabilities(&self) -> loft_harness::Capabilities {
            FakeHarness.capabilities()
        }

        fn open_session(
            &self,
            cfg: loft_harness::SessionConfig,
        ) -> anyhow::Result<loft_harness::SessionHandle> {
            let path = cfg.env.get("PATH").cloned().unwrap_or_default();
            self.seen_paths.lock().unwrap().push(path.clone());
            if !path.contains("/fresh/login/bin") {
                anyhow::bail!("binary not found on PATH: {path}");
            }
            FakeHarness.open_session(cfg)
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let seen_paths = Arc::new(Mutex::new(Vec::new()));
    let (env_tx, env_rx) = tokio::sync::watch::channel(false);
    let mut initial = HashMap::new();
    initial.insert("PATH".into(), "/usr/bin:/bin".into());

    let core = Core::new(
        Store::open(&dir.path().join("db.sqlite")).unwrap(),
        vec![Arc::new(EnvCheckingHarness {
            seen_paths: seen_paths.clone(),
        })],
        CoreOptions {
            env: Arc::new(initial),
            env_ready: Some(env_rx),
            ..Default::default()
        },
    );
    let thread = new_thread(&core, dir.path()).await;

    let updater = core.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(30)).await;
        let mut fresh = HashMap::new();
        fresh.insert("PATH".into(), "/fresh/login/bin:/usr/bin:/bin".into());
        updater.update_env(Arc::new(fresh));
        let _ = env_tx.send(true);
    });

    core.handle(Request::SendMessage {
        thread_id: thread.id.clone(),
        text: "hello after cold boot".into(),
        attachments: vec![],
    })
    .await
    .expect("session should wait for env_ready and use updated live env");

    let seen = seen_paths.lock().unwrap().clone();
    assert_eq!(seen, vec!["/fresh/login/bin:/usr/bin:/bin".to_owned()]);
    core.shutdown().await;
}

/// An agent is told which folder is the engine's own, by the name the
/// computer has for it.
#[tokio::test]
async fn a_session_is_told_the_private_folder() {
    struct Telling(tokio::sync::mpsc::UnboundedSender<Option<PathBuf>>);

    impl Harness for Telling {
        fn id(&self) -> HarnessId {
            FakeHarness.id()
        }

        fn capabilities(&self) -> loft_harness::Capabilities {
            FakeHarness.capabilities()
        }

        fn open_session(
            &self,
            cfg: loft_harness::SessionConfig,
        ) -> anyhow::Result<loft_harness::SessionHandle> {
            self.0.send(cfg.private_dir.clone()).unwrap();
            FakeHarness.open_session(cfg)
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let real = scratch_paths(&home).private_dir();
    #[cfg(unix)]
    let home = {
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&home, &link).unwrap();
        link
    };
    let (tell, mut told) = tokio::sync::mpsc::unbounded_channel();
    let core = Core::new(
        Store::open(&dir.path().join("db.sqlite")).unwrap(),
        vec![Arc::new(Telling(tell))],
        CoreOptions {
            paths: Some(Paths::new(home)),
            ..Default::default()
        },
    );
    let thread = new_thread(&core, dir.path()).await;
    let hello = Request::SendMessage {
        thread_id: thread.id.clone(),
        text: "hello".into(),
        attachments: vec![],
    };
    core.handle(hello).await.unwrap();
    let told = told.recv().await.unwrap();
    assert_eq!(told, Some(loft_config::canonicalize(real).unwrap()));
    core.shutdown().await;
}

// The agent is a shell script and says through a FIFO whether anything of it
// still runs.
#[cfg(unix)]
#[tokio::test]
async fn a_question_nobody_waits_for_ends_the_agent_and_what_it_started() {
    use std::io::{BufRead as _, Read as _};
    let dir = tempfile::tempdir().unwrap();
    let (agent, alive) = (dir.path().join("claude"), dir.path().join("alive"));
    let made = std::process::Command::new("mkfifo").arg(&alive).status();
    assert!(made.unwrap().success());
    let script = format!(
        "#!/bin/sh\nexec 9> '{}'\nsleep 600 &\necho started >&9\nwait\n",
        alive.display()
    );
    loft_config::write_program(&agent, script).unwrap();
    let mut config = loft_config::Config::default();
    config.harness.claude.path = agent.display().to_string();
    let core = Core::new(
        Store::open(&dir.path().join("db.sqlite")).unwrap(),
        vec![Arc::new(FakeHarness)],
        CoreOptions {
            env: Arc::new([("PATH".into(), "/usr/bin:/bin".into())].into()),
            config,
            ..Default::default()
        },
    );
    let asker = core.clone();
    let question = tokio::spawn(async move {
        let claude = HarnessId(HarnessId::CLAUDE.into());
        asker.ask_once("hello".into(), claude, None).await
    });
    // Read on a thread of its own: the test's end doesn't wait for it.
    let (started, has_started) = tokio::sync::oneshot::channel();
    let (ended, has_ended) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let mut from = std::io::BufReader::new(std::fs::File::open(alive).unwrap());
        let mut line = String::new();
        from.read_line(&mut line).unwrap();
        let _ = started.send(line);
        // Its end comes when the last program that has the FIFO open is gone.
        from.read_to_end(&mut Vec::new()).unwrap();
        let _ = ended.send(());
    });
    let limit = Duration::from_secs(60);
    let line = tokio::time::timeout(limit, has_started).await;
    assert_eq!(line.expect("the agent never started").unwrap(), "started\n");
    question.abort();
    let end = tokio::time::timeout(limit, has_ended).await;
    end.expect("the agent or what it started still runs")
        .unwrap();
}

/// An agent the test plays itself: what each session was opened with, and
/// the session's ends.
struct PlayedHarness(
    &'static str,
    tokio::sync::mpsc::UnboundedSender<PlayedSession>,
);

struct PlayedSession {
    cfg: loft_harness::SessionConfig,
    ends: loft_harness::SessionEnds,
}

impl Harness for PlayedHarness {
    fn id(&self) -> HarnessId {
        HarnessId(self.0.into())
    }

    fn capabilities(&self) -> loft_harness::Capabilities {
        loft_harness::Capabilities {
            native_fork: true,
            stops_background: self.0 == HarnessId::OPENCODE,
            ..Default::default()
        }
    }

    fn project_files(
        &self,
        cwd: &std::path::Path,
        _env: &HashMap<String, String>,
    ) -> Vec<loft_harness::brought::Brought> {
        let mut finder = loft_harness::brought::Finder::new(cwd);
        finder.settings(&cwd.join("agent.json"), &[], &["servers"]);
        finder.found()
    }

    /// Its program is a text, which says whether it does.
    fn starts(
        &self,
        _env: &std::collections::HashMap<String, String>,
        binary: &std::path::Path,
    ) -> anyhow::Result<()> {
        let text = std::fs::read_to_string(binary)?;
        anyhow::ensure!(!text.contains("broken"), "It says: {text}");
        Ok(())
    }
    fn open_session(
        &self,
        cfg: loft_harness::SessionConfig,
    ) -> anyhow::Result<loft_harness::SessionHandle> {
        let (handle, ends) = loft_harness::SessionHandle::pair();
        let _ = self.1.send(PlayedSession { cfg, ends });
        Ok(handle)
    }

    fn list_models(
        &self,
        _env: &HashMap<String, String>,
        _binary: Option<PathBuf>,
    ) -> anyhow::Result<loft_harness::Offered> {
        let mode = |id: &str| loft_protocol::ModeInfo {
            id: Some(id.into()),
            level: loft_harness::modes::level(id),
            ..Default::default()
        };
        Ok(loft_harness::Offered {
            models: Vec::new(),
            modes: ["default", "auto", "mine", "yolo", "plan"].map(mode).into(),
        })
    }
}

impl PlayedSession {
    /// The next command, which must come soon.
    async fn command(&mut self) -> loft_harness::SessionCommand {
        loop {
            let next = tokio::time::timeout(Duration::from_secs(10), self.ends.commands.recv())
                .await
                .expect("the agent was told nothing")
                .expect("the thread let go of the agent");
            if !Self::is_look(&next) {
                return next;
            }
        }
    }

    /// Asked how much of its plan is used, which these don't say.
    fn is_look(command: &loft_harness::SessionCommand) -> bool {
        matches!(command, loft_harness::SessionCommand::Limits { .. })
    }

    /// Whether the agent was told nothing more.
    fn told_nothing(&mut self) -> bool {
        std::iter::from_fn(|| self.ends.commands.try_recv().ok()).all(|c| Self::is_look(&c))
    }

    fn ready(&self, id: &str) {
        self.ends.emit(loft_harness::HarnessEvent::SessionReady {
            native_session_id: id.into(),
            model: None,
            slash_commands: vec![],
            models: vec![],
        });
    }

    /// Takes a message and finishes its turn, with `also` said just before
    /// the end.
    async fn turn(&mut self, also: Vec<loft_harness::HarnessEvent>) -> loft_harness::TurnInput {
        let loft_harness::SessionCommand::StartTurn(input) = self.command().await else {
            panic!("not a message")
        };
        self.ends.emit(loft_harness::HarnessEvent::TurnStarted);
        for event in also {
            self.ends.emit(event);
        }
        self.ends.emit(completed());
        input
    }

    /// Says `events` outside a turn.
    fn says(&self, events: Vec<loft_harness::HarnessEvent>) {
        for event in events {
            self.ends.emit(event);
        }
    }

    /// The thread leaves the agent alone: `why`.
    async fn stays(&mut self, why: &str) {
        self.stays_past(NOTHING_HAPPENS, why).await;
    }

    /// The same, well after `time`.
    async fn stays_past(&mut self, time: Duration, why: &str) {
        let told = tokio::time::timeout(3 * time / 2, self.command()).await;
        assert!(told.is_err(), "it was told something, but {why}");
    }

    /// The thread ends the agent, having nothing for it to do.
    async fn is_ended(&mut self) {
        assert!(matches!(
            self.command().await,
            loft_harness::SessionCommand::Shutdown
        ));
    }
}

fn completed() -> loft_harness::HarnessEvent {
    loft_harness::HarnessEvent::TurnCompleted {
        status: TurnStatus::Completed,
        usage: None,
        error: None,
    }
}

struct Played {
    core: Arc<Core>,
    thread: Thread,
    sessions: tokio::sync::mpsc::UnboundedReceiver<PlayedSession>,
    played: tokio::sync::mpsc::UnboundedSender<PlayedSession>,
    config: loft_config::Config,
    rest: Duration,
    _dir: tempfile::TempDir,
}

impl Played {
    /// A thread with the played agent, ended after `rest` with nothing to do.
    async fn new(rest: Duration, change: impl FnOnce(&mut CoreOptions)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (tx, sessions) = tokio::sync::mpsc::unbounded_channel();
        let mut opts = CoreOptions {
            idle_timeout: Some(rest),
            ..Default::default()
        };
        // Whatever a test turns on, no real agent of this computer starts.
        opts.config.harness.codex.path = "/nonexistent/codex".into();
        opts.config.harness.claude.path = "/nonexistent/claude".into();
        change(&mut opts);
        let config = opts.config.clone();
        let core = Self::core(dir.path(), &tx, opts);
        let Response::Project { project } = core
            .handle(Request::AddProject {
                path: dir.path().to_string_lossy().into_owned(),
                name: None,
            })
            .await
            .unwrap()
        else {
            panic!()
        };
        let Response::Thread { thread } = core
            .handle(Request::CreateThread {
                project_id: project.id,
                harness: HarnessId(HarnessId::CODEX.into()),
                title: None,
            })
            .await
            .unwrap()
        else {
            panic!()
        };
        Self {
            core,
            thread,
            sessions,
            played: tx,
            config,
            rest,
            _dir: dir,
        }
    }

    fn core(
        dir: &std::path::Path,
        tx: &tokio::sync::mpsc::UnboundedSender<PlayedSession>,
        opts: CoreOptions,
    ) -> Arc<Core> {
        Core::new(
            Store::open(&dir.join("db.sqlite")).unwrap(),
            vec![
                Arc::new(PlayedHarness(HarnessId::CODEX, tx.clone())),
                Arc::new(PlayedHarness(HarnessId::CLAUDE, tx.clone())),
                Arc::new(PlayedHarness(HarnessId::OPENCODE, tx.clone())),
            ],
            opts,
        )
    }

    /// The daemon ends and starts again.
    async fn restart(&mut self) {
        self.core.shutdown().await;
        let opts = CoreOptions {
            idle_timeout: Some(self.rest),
            config: self.config.clone(),
            ..Default::default()
        };
        self.core = Self::core(self._dir.path(), &self.played, opts);
    }

    async fn send(&self, text: &str) {
        self.core
            .handle(Request::SendMessage {
                thread_id: self.thread.id.clone(),
                text: text.into(),
                attachments: vec![],
            })
            .await
            .unwrap();
    }

    async fn session(&mut self) -> PlayedSession {
        tokio::time::timeout(Duration::from_secs(10), self.sessions.recv())
            .await
            .expect("no agent was started")
            .unwrap()
    }

    /// The thread's agent is asked for its status, which starts it, and
    /// has none.
    async fn asked_status(&mut self) -> PlayedSession {
        let (core, id) = (self.core.clone(), self.thread.id.clone());
        let asked = tokio::spawn(async move {
            core.handle(Request::AgentInfo {
                thread_id: id,
                kind: loft_protocol::AgentInfoKind::Status,
            })
            .await
        });
        let mut session = self.session().await;
        let loft_harness::SessionCommand::Query { reply, .. } = session.command().await else {
            panic!("not a question")
        };
        let _ = reply.send(Err("nothing".into()));
        assert!(asked.await.unwrap().is_err());
        session
    }

    /// These agents take a new effort only when they are started again.
    async fn set_effort(&self, effort: &str) {
        self.core
            .handle(Request::SetEffort {
                thread_id: self.thread.id.clone(),
                effort: Some(effort.into()),
                agent: None,
            })
            .await
            .unwrap();
    }

    async fn run_with(&self, harness: &str) {
        self.core
            .handle(Request::SetThreadHarness {
                thread_id: self.thread.id.clone(),
                harness: HarnessId(harness.into()),
                model: None,
                effort: None,
            })
            .await
            .unwrap();
    }

    fn now(&self) -> Thread {
        thread_snapshot(&self.core, &self.thread.id).0
    }

    async fn until(&self, pred: impl Fn(&Thread, &[loft_protocol::Turn]) -> bool) {
        wait_for(&self.core, &self.thread.id, pred).await;
    }
}

/// Long enough that no test gets there.
const NEVER: Duration = Duration::from_secs(3600);
/// Ended as soon as there is nothing to do.
const SOON: Duration = Duration::from_millis(1);
/// How long to look whether something that must not happen does. It is far
/// more than `SOON`; a computer too slow for it hides a fault, it doesn't
/// make one up.
const NOTHING_HAPPENS: Duration = Duration::from_millis(50);
/// Ended a while after there is nothing to do: a test on a slow computer does
/// something about it before.
const LATER: Duration = Duration::from_secs(2);

#[tokio::test]
async fn an_agent_with_nothing_to_do_is_ended_and_comes_back_with_the_next_message() {
    let mut p = Played::new(SOON, |o| {
        o.mcp_bridge = Some(crate::McpBridge {
            exe: "/nonexistent/aere-agentsd".into(),
            home: "/nonexistent".into(),
        });
    })
    .await;
    p.send("first").await;
    let mut first = p.session().await;
    let key = first.cfg.env[crate::SESSION_PASS_ENV].clone();
    assert!(p.core.agent_with_key(&key).is_some());
    assert_eq!(first.cfg.resume, None);
    first.ready("S");
    assert_eq!(first.turn(vec![]).await.text, "first");
    first.is_ended().await;
    // What it left running can do nothing more in its name.
    assert!(p.core.agent_with_key(&key).is_none());
    drop(first);
    assert_eq!(p.now().status, ThreadStatus::Idle);

    p.send("second").await;
    let mut second = p.session().await;
    assert_eq!(second.cfg.resume.as_deref(), Some("S"));
    assert_eq!(second.turn(vec![]).await.text, "second");
    second.is_ended().await;
}

/// A chat whose agent is a file that can be replaced.
struct Versioned {
    p: Played,
    program: std::path::PathBuf,
    _bin: tempfile::TempDir,
}

impl Versioned {
    /// Its agent has said something, and has nothing to do since.
    async fn new(rest: Duration) -> (Self, PlayedSession) {
        let bin = tempfile::tempdir().unwrap();
        let program = bin.path().join("codex");
        std::fs::write(&program, "one").unwrap();
        let mut p = Played::new(rest, |o| {
            o.version_wait = SOON;
            o.word_wait = LATER;
            o.config.harness.codex.path = program.to_string_lossy().into_owned();
        })
        .await;
        p.send("first").await;
        let mut first = p.session().await;
        first.ready("S");
        first.turn(vec![]).await;
        p.until(turn_done).await;
        let _bin = bin;
        (Self { p, program, _bin }, first)
    }

    /// Another one is put in its place, as an installer does.
    fn replace(&self, text: &str) {
        let next = self.program.with_extension("next");
        std::fs::write(&next, text).unwrap();
        std::fs::rename(&next, &self.program).unwrap();
    }

    /// What the person is told of it.
    async fn error(&self) -> Option<String> {
        let codex = HarnessId(HarnessId::CODEX.into());
        match self.p.core.probe_harness(&codex).await.unwrap() {
            Response::HarnessStatus { status } => status.error,
            other => panic!("{other:?}"),
        }
    }

    /// Aere was asked to update it, and has.
    async fn updated(&self) {
        let codex = HarnessId(HarnessId::CODEX.into());
        self.p.core.take_new_version(&codex).await;
    }

    /// The next message starts the new one, in the same conversation.
    async fn comes_back(&mut self) {
        self.p.send("next").await;
        let mut next = self.p.session().await;
        assert_eq!(next.cfg.resume.as_deref(), Some("S"));
        assert_eq!(next.turn(vec![]).await.text, "next");
    }
}

#[tokio::test]
async fn a_chat_with_nothing_to_do_takes_its_agents_new_version() {
    let (mut v, mut first) = Versioned::new(NEVER).await;
    v.updated().await;
    first.stays("it is the same one").await;
    v.replace("another");
    v.updated().await;
    first.is_ended().await;
    drop(first);
    v.comes_back().await;
}

#[tokio::test]
async fn one_at_work_takes_the_new_version_once_it_is_done() {
    use loft_harness::HarnessEvent;
    let (mut v, mut first) = Versioned::new(NEVER).await;
    first.says(vec![HarnessEvent::BackgroundTasks(vec![
        "npm start".into(),
    ])]);
    v.p.until(|t, _| !t.waiting_on.is_empty()).await;
    v.replace("another");
    v.updated().await;
    first.stays("a command runs").await;
    first.says(vec![HarnessEvent::BackgroundTasks(vec![])]);
    first.stays("it may have something to say about it").await;
    first.is_ended().await;
    drop(first);
    v.comes_back().await;
}

/// The agent updated itself, or somebody did in a terminal: nobody says so.
#[tokio::test]
async fn a_new_version_nobody_told_of_is_seen_with_the_next_message() {
    let (mut v, mut first) = Versioned::new(NEVER).await;
    first.stays("it is the same one").await;
    v.replace("another");
    first.stays("nothing has happened in the chat").await;
    // Nobody knows yet whether the new one starts.
    v.p.send("second").await;
    assert_eq!(first.turn(vec![]).await.text, "second");
    first.is_ended().await;
    drop(first);
    v.comes_back().await;
}

/// Also when the agent would have been ended for having had nothing to do:
/// the chat would come back as one that doesn't start.
#[tokio::test]
async fn a_version_that_does_not_start_takes_no_chat_along() {
    let (mut v, mut first) = Versioned::new(LATER).await;
    // (What is known of it is kept for a while.)
    v.error().await;
    v.replace("broken");
    v.updated().await;
    first.stays_past(LATER, "the new one is broken").await;
    let codex = HarnessId(HarnessId::CODEX.into());
    let why = v.error().await.unwrap();
    assert!(why.contains("broken"), "{why}");
    v.p.send("second").await;
    assert_eq!(first.turn(vec![]).await.text, "second");
    first.stays_past(LATER, "it still is").await;
    v.replace("another");
    v.updated().await;
    assert_eq!(v.p.core.why_it_fails(&codex), None);
    first.is_ended().await;
    drop(first);
    v.comes_back().await;
}

/// A program that writes to itself is another one after each start.
#[cfg(unix)]
#[tokio::test]
async fn a_version_that_changes_with_every_start_is_not_tried_for_ever() {
    let (v, mut first) = Versioned::new(NEVER).await;
    let next = v.program.with_extension("next");
    loft_config::write_program(&next, "#!/bin/sh\necho '# started' >> \"$0\"\n").unwrap();
    std::fs::rename(&next, &v.program).unwrap();
    v.p.core
        .look_for_versions(&HarnessId(HarnessId::CODEX.into()));
    let starts = || {
        let program = std::fs::read_to_string(&v.program).unwrap();
        program.lines().filter(|line| *line == "# started").count()
    };
    let most = usize::from(crate::agent_versions::MOST_CHANGES);
    tokio::time::timeout(Duration::from_secs(20), async {
        while starts() < most {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("it is tried again");
    first
        .stays_past(Duration::from_millis(500), "it isn't known to start")
        .await;
    assert_eq!(starts(), most);
}

/// Half of the new one may be there.
#[tokio::test]
async fn nothing_moves_while_an_agent_is_being_updated() {
    let (mut v, mut first) = Versioned::new(LATER).await;
    let codex = || HarnessId::CODEX.to_owned();
    crate::lock(&v.p.core.updating).insert(codex());
    v.replace("another");
    first.stays_past(LATER, "it is being updated").await;
    crate::lock(&v.p.core.updating).remove(&codex());
    v.updated().await;
    first.is_ended().await;
    drop(first);
    v.comes_back().await;
}

/// What it still has to do keeps it: each time the end comes only once that
/// is over.
#[tokio::test]
async fn an_agent_with_something_to_do_is_not_ended() {
    use loft_harness::HarnessEvent;
    let approval = || HarnessEvent::RequestOpened {
        native_id: "ask".into(),
        kind: loft_protocol::RequestKind::Question,
        title: "run it".into(),
        detail: serde_json::Value::Null,
        options: vec![DecisionKind::AllowOnce],
        related_item: None,
    };
    // How each begins and ends, and how the thread shows that it has it.
    type Has = fn(&Thread) -> bool;
    let cases: Vec<(HarnessEvent, HarnessEvent, Has)> = vec![
        (
            HarnessEvent::BackgroundTasks(vec!["npm start".into()]),
            HarnessEvent::BackgroundTasks(vec![]),
            |t| !t.waiting_on.is_empty(),
        ),
        (
            HarnessEvent::Holds(true),
            HarnessEvent::Holds(false),
            |_| true,
        ),
        (
            approval(),
            HarnessEvent::RequestResolved {
                native_id: "ask".into(),
            },
            |t| t.status == ThreadStatus::WaitingApproval,
        ),
        (
            HarnessEvent::ItemStarted {
                parent: None,
                native_id: "step".into(),
                body: ItemBody::ToolCall {
                    tool: "Bash".into(),
                    tool_kind: loft_protocol::ToolKind::Command,
                    title: "make".into(),
                    input: serde_json::Value::Null,
                    output: None,
                    is_error: false,
                    images: Vec::new(),
                },
            },
            HarnessEvent::ItemCompleted {
                native_id: "step".into(),
                body: None,
                tool_result: None,
                status: ItemStatus::Completed,
            },
            |_| true,
        ),
    ];
    for (begins, ends, has) in cases {
        let what = format!("{begins:?}");
        let mut p = Played::new(NEVER, |o| o.idle_timeout = Some(SOON)).await;
        p.send("go").await;
        let mut s = p.session().await;
        s.ready("S");
        // It begins while the turn runs and is there when it ends; an
        // approval that no turn asks for comes from the agent by itself, and
        // so does the step that follows.
        let asked = matches!(
            begins,
            HarnessEvent::RequestOpened { .. } | HarnessEvent::ItemStarted { .. }
        );
        if asked {
            s.turn(vec![HarnessEvent::Holds(true)]).await;
            p.until(turn_done).await;
            s.ends.emit(begins);
            s.ends.emit(HarnessEvent::Holds(false));
        } else {
            s.turn(vec![begins]).await;
        }
        p.until(|t, turns| turn_done(t, turns) && has(t)).await;
        tokio::time::sleep(NOTHING_HAPPENS).await;
        assert!(s.told_nothing(), "ended with {what}");
        s.ends.emit(ends);
        s.is_ended().await;
    }
}

/// What comes at the moment its time is over goes first. Which of the two
/// the thread looks at is chance, so there are many of them.
#[tokio::test]
async fn what_comes_as_an_agent_would_be_ended_keeps_it() {
    use loft_harness::HarnessEvent;
    const MANY: usize = 200;
    // From the agent: at last that it holds something.
    let mut p = Played::new(NEVER, |o| o.idle_timeout = Some(Duration::ZERO)).await;
    p.send("go").await;
    let mut s = p.session().await;
    s.ready("S");
    let mut also: Vec<_> = vec![completed()];
    also.extend((0..MANY).map(|n| HarnessEvent::Title(format!("Title {n}"))));
    also.push(HarnessEvent::Holds(true));
    let loft_harness::SessionCommand::StartTurn(_) = s.command().await else {
        panic!("not a message")
    };
    s.ends.emit(HarnessEvent::TurnStarted);
    s.says(also);
    let last = format!("Title {}", MANY - 1);
    p.until(|t, _| t.title == last).await;
    tokio::time::sleep(NOTHING_HAPPENS).await;
    assert!(s.told_nothing(), "ended though it holds something");

    // From the person: at last a message.
    let mut p = Played::new(NEVER, |o| o.idle_timeout = Some(Duration::ZERO)).await;
    p.send("go").await;
    let mut s = p.session().await;
    s.ready("S");
    let loft_harness::SessionCommand::StartTurn(_) = s.command().await else {
        panic!("not a message")
    };
    s.says(vec![HarnessEvent::TurnStarted, completed()]);
    let thread = p.core.thread_handle(&p.thread.id).unwrap();
    for n in 0..MANY {
        let (reply, _) = tokio::sync::oneshot::channel();
        let draft = Some(format!("draft {n}"));
        let sent = thread.send(crate::thread::ThreadCmd::SetDraft { draft, reply });
        assert!(sent.is_ok());
    }
    let (reply, _) = tokio::sync::oneshot::channel();
    let message = crate::thread::ThreadCmd::SendMessage {
        message: crate::thread::Outgoing::typed("more".into(), vec![]),
        by_person: true,
        reply,
    };
    assert!(thread.send(message).is_ok());
    let loft_harness::SessionCommand::StartTurn(input) = s.command().await else {
        panic!("ended with a message on its way")
    };
    assert_eq!(input.text, "more");
}

async fn rename(p: &Played, title: &str) {
    p.core
        .handle(Request::RenameThread {
            thread_id: p.thread.id.clone(),
            title: title.into(),
        })
        .await
        .unwrap();
}

/// Nor is one that couldn't pick the conversation up again, or any with the
/// time set to 0.
#[tokio::test]
async fn an_agent_that_would_not_come_back_is_not_ended() {
    use loft_harness::HarnessEvent;
    let mut p = Played::new(SOON, |_| {}).await;
    p.send("go").await;
    let mut s = p.session().await;
    s.ends.emit(HarnessEvent::CannotResume);
    s.ready("S");
    s.turn(vec![]).await;
    p.until(turn_done).await;
    tokio::time::sleep(NOTHING_HAPPENS).await;
    p.send("again").await;
    assert_eq!(s.turn(vec![]).await.text, "again");

    let mut p = Played::new(SOON, |o| {
        o.idle_timeout = None;
        o.config.harness.codex.idle_timeout_minutes = 0;
    })
    .await;
    p.send("go").await;
    let mut s = p.session().await;
    s.turn(vec![]).await;
    p.until(turn_done).await;
    tokio::time::sleep(NOTHING_HAPPENS).await;
    p.send("again").await;
    assert_eq!(s.turn(vec![]).await.text, "again");
}

/// An agent asked something before the first message has nothing to resume.
#[tokio::test]
async fn a_conversation_that_never_began_is_not_resumed() {
    let mut p = Played::new(NEVER, |_| {}).await;
    let mut s = p.asked_status().await;
    s.ready("S");
    p.until(|t, _| t.native_session_id.as_deref() == Some("S"))
        .await;
    p.set_effort("high").await;
    s.is_ended().await;
    drop(s);
    p.send("first").await;
    assert_eq!(p.session().await.cfg.resume, None);
}

#[tokio::test]
async fn a_thread_takes_the_agents_title_until_the_person_names_it() {
    use loft_harness::HarnessEvent;
    let title = |t: &str| HarnessEvent::Title(t.into());
    let mut p = Played::new(NEVER, |_| {}).await;
    p.send("fix the login, it fails on Safari").await;
    let mut s = p.session().await;
    let name_for = s.turn(vec![title("\"Safari login\"")]).await.name_for;
    assert_eq!(
        name_for.as_deref(),
        Some("fix the login, it fails on Safari")
    );
    p.until(|t, turns| t.title == "Safari login" && turn_done(t, turns))
        .await;
    let before = p.now().updated_at_ms;
    s.ends.emit(title("Safari and Firefox login"));
    p.until(|t, _| t.title == "Safari and Firefox login").await;
    assert_eq!(p.now().updated_at_ms, before, "a name isn't activity");
    s.ends.emit(title("  "));
    p.send("next").await;
    assert_eq!(s.turn(vec![]).await.name_for, None, "asked once");
    p.until(|t, turns| turns.len() == 2 && turn_done(t, turns))
        .await;
    assert_eq!(p.now().title, "Safari and Firefox login");

    // The person's own, though it reads the same.
    rename(&p, "Safari and Firefox login").await;
    s.ends.emit(title("Theirs"));
    p.send("more").await;
    s.turn(vec![]).await;
    p.until(|t, turns| turns.len() == 3 && turn_done(t, turns))
        .await;
    assert_eq!(p.now().title, "Safari and Firefox login");

    // One with a name from the start, and one that an agent is asked for.
    let mut p = Played::new(NEVER, |_| {}).await;
    rename(&p, "Named first").await;
    p.send("hello").await;
    let mut s = p.session().await;
    assert_eq!(s.turn(vec![title("Theirs")]).await.name_for, None);
    p.until(turn_done).await;
    assert_eq!(p.now().title, "Named first");

    let mut p = Played::new(NEVER, |o| {
        o.config.titles.generate = true;
        // An agent that can't be asked: nothing real is started.
        o.config.titles.agent = "fake".into();
    })
    .await;
    p.send("hello").await;
    let mut s = p.session().await;
    assert_eq!(s.turn(vec![title("Theirs")]).await.name_for, None);
    p.until(turn_done).await;
    assert_eq!(p.now().title, "hello");
}

#[tokio::test]
async fn only_codex_gets_the_standing_note_and_only_when_the_user_wants_it() {
    for (wanted, tools, agent, said) in [
        (false, true, HarnessId::CODEX, false),
        (true, true, HarnessId::CODEX, true),
        (true, false, HarnessId::CODEX, false),
        (true, true, HarnessId::CLAUDE, false),
    ] {
        let mut p = Played::new(NEVER, |o| {
            o.config.threads.codex_note = wanted;
            o.mcp_bridge = tools.then(|| McpBridge {
                exe: "/nonexistent/aere-agentsd".into(),
                home: o.attachments_dir.join("nowhere"),
            });
        })
        .await;
        p.run_with(agent).await;
        p.send("hello").await;
        let note = p.session().await.cfg.standing_note;
        assert_eq!(note.is_some_and(|n| n.contains("Aere's report tool")), said);
    }
}

/// Codex keeps the instructions a conversation began with: it is told once of a machine that was connected later.
#[cfg(unix)]
#[tokio::test]
async fn codex_hears_once_of_a_machine_connected_later() {
    let programs = tempfile::tempdir().unwrap();
    crate::write_executable(&programs.path().join("ssh"), "#!/bin/sh\n").unwrap();
    let mut p = Played::new(NEVER, |o| {
        let home = programs.path().join("home");
        o.env = Arc::new([("PATH".into(), programs.path().display().to_string())].into());
        o.paths = Some(loft_config::Paths::new(home.clone()));
        std::fs::create_dir_all(home.join("private")).unwrap();
        o.mcp_bridge = Some(McpBridge {
            exe: "/opt/aere/aere-agentsd".into(),
            home,
        });
    })
    .await;
    p.send("one").await;
    let mut s = p.session().await;
    assert_eq!(s.cfg.standing_note, None);
    s.ready("S");
    assert_eq!(s.turn(vec![]).await.text, "one");
    p.until(|t, turns| t.status == ThreadStatus::Idle && turns.len() == 1)
        .await;

    let machines = crate::machine_work::tests::with_a_mac_mini(&p.core);
    use loft_harness::HarnessEvent::{Shortened, Told};
    let texts = ["/status", "two", "three", "four", "five", "six", "seven"];
    let mut beside = Vec::new();
    let mut others = 0;
    let typed = |text: &str| crate::thread::Outgoing::typed(text.into(), vec![]);
    for (turn, text) in texts.into_iter().enumerate() {
        match text {
            "four" => machines(&["Mac mini", "Workshop"]),
            // None is left, and there it is again.
            "five" => machines(&[]),
            "six" => machines(&["Mac mini", "Workshop"]),
            _ => {}
        }
        // Not with what another agent writes, nor with what comes by itself.
        if text == "two" {
            let report = crate::thread::Outgoing {
                from: Some(MessageFrom::Coordinator),
                ..typed("report")
            };
            let ways = [
                (report, crate::Way::Send),
                (typed("nightly"), crate::Way::Scheduled),
            ];
            for (message, way) in ways {
                (p.core.send_in(&p.thread.id, message, way).await).unwrap();
                assert_eq!(s.turn(vec![]).await.beside, None);
                others += 1;
                p.until(|t, turns| {
                    t.status == ThreadStatus::Idle && turns.len() == turn + 1 + others
                })
                .await;
            }
            // The coordinator passes on what the person wrote to it.
            let passed_on = crate::thread::Outgoing {
                from: Some(MessageFrom::Forwarded {
                    note: None,
                    also_in: vec![],
                }),
                most: Some(loft_protocol::Writer {
                    agent: HarnessId(HarnessId::CODEX.into()),
                    mode: p.thread.permission_mode,
                    mode_id: None,
                }),
                ..typed(text)
            };
            let way = crate::Way::Send;
            (p.core.send_in(&p.thread.id, passed_on, way).await).unwrap();
        } else {
            p.send(text).await;
        }
        let also = match text {
            // A command: Codex isn't told anything beside it.
            "/status" => vec![],
            "six" => vec![Shortened],
            _ => vec![Told],
        };
        let input = s.turn(also).await;
        assert!(input.text.starts_with(text));
        beside.push(input.beside);
        p.until(|t, turns| t.status == ThreadStatus::Idle && turns.len() == turn + 2 + others)
            .await;
    }
    let (line, _) = p.core.codex_machines().unwrap();
    let mini = beside[1].clone().unwrap();
    assert!(
        mini.starts_with("This chat\u{2019}s commands run on this computer."),
        "{mini}"
    );
    assert!(mini.contains("by ssh: mac-mini."), "{mini}");
    // Once, until there are others or it was shortened.
    let (mini, both) = (Some(mini), Some(line.clone()));
    assert_eq!(
        beside,
        [mini.clone(), mini, None, both.clone(), None, None, both]
    );
    // A fork of all of it knows them too. One of an earlier turn may not have heard.
    let (now, turns, ..) = thread_snapshot(&p.core, &p.thread.id);
    let codex = HarnessId(HarnessId::CODEX.into());
    let knows = |turn: Option<&loft_protocol::Turn>| {
        let source = p.core.fork_source(&now, &codex, turn.map(|turn| &turn.id));
        source.unwrap().unwrap().machines.is_some()
    };
    assert!(knows(None) && knows(turns.last()) && !knows(turns.first()));
    // What the person reads is what they wrote.
    let items = thread_snapshot(&p.core, &p.thread.id).2;
    assert!(
        items
            .iter()
            .all(|i| !format!("{:?}", i.body).contains("by ssh"))
    );

    // One that begins with them has them in its instructions.
    let Response::Thread { thread } = p
        .core
        .handle(Request::CreateThread {
            project_id: p.thread.project_id.clone(),
            harness: HarnessId(HarnessId::CODEX.into()),
            title: None,
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    p.thread = thread;
    p.send("one").await;
    let mut s = p.session().await;
    assert_eq!(s.cfg.standing_note, Some(line));
    s.ready("T");
    assert_eq!(s.turn(vec![]).await.text, "one");
}

#[tokio::test]
async fn an_agent_is_not_ended_while_its_turn_runs() {
    let mut p = Played::new(SOON, |_| {}).await;
    p.send("go").await;
    let mut s = p.session().await;
    s.ready("S");
    assert!(matches!(
        s.command().await,
        loft_harness::SessionCommand::StartTurn(_)
    ));
    s.ends.emit(loft_harness::HarnessEvent::TurnStarted);
    tokio::time::sleep(NOTHING_HAPPENS).await;
    assert!(s.told_nothing(), "ended while its turn ran");
    s.ends.emit(completed());
    s.is_ended().await;
}

/// A subagent it started, and a tab it handed to the person.
#[tokio::test]
async fn an_agent_others_still_work_for_is_not_ended() {
    use loft_harness::{HarnessEvent, ToolResult};
    let mut p = Played::new(SOON, |_| {}).await;
    p.send("go").await;
    let mut s = p.session().await;
    s.turn(vec![
        HarnessEvent::ItemStarted {
            parent: None,
            native_id: "sub".into(),
            body: ItemBody::ToolCall {
                tool: "Agent".into(),
                tool_kind: loft_protocol::ToolKind::Subagent,
                title: "look".into(),
                input: serde_json::Value::Null,
                output: None,
                is_error: false,
                images: Vec::new(),
            },
        },
        HarnessEvent::ToolOutput {
            native_id: "sub".into(),
            result: ToolResult {
                output: "started".into(),
                is_error: false,
                images: Vec::new(),
            },
        },
    ])
    .await;
    p.until(turn_done).await;
    tokio::time::sleep(NOTHING_HAPPENS).await;
    assert!(s.told_nothing(), "ended with a subagent at work");

    let handle = p.core.thread_handle(&p.thread.id).unwrap();
    let handover = |reason: Option<&str>| {
        let reason = reason.map(str::to_owned);
        let _ = handle.send(ThreadCmd::Handover { reason });
    };
    handover(Some("sign in"));
    p.until(|t, _| t.handover.is_some()).await;
    s.ends.emit(HarnessEvent::ItemCompleted {
        native_id: "sub".into(),
        body: None,
        tool_result: None,
        status: ItemStatus::Completed,
    });
    tokio::time::sleep(NOTHING_HAPPENS).await;
    assert!(s.told_nothing(), "ended with a tab handed over");
    handover(None);
    s.is_ended().await;
}

/// What one process held doesn't keep the next; that it was lost is said.
#[tokio::test]
async fn a_new_process_holds_nothing() {
    use loft_harness::HarnessEvent;
    for held in [HarnessEvent::Holds(true), HarnessEvent::CannotResume] {
        let lost = matches!(held, HarnessEvent::Holds(_));
        let mut p = Played::new(SOON, |_| {}).await;
        p.send("go").await;
        let mut s = p.session().await;
        s.ready("S");
        s.turn(vec![held]).await;
        p.until(turn_done).await;
        p.set_effort("high").await;
        s.is_ended().await;
        drop(s);
        p.send("again").await;
        let mut s = p.session().await;
        s.turn(vec![]).await;
        s.is_ended().await;
        drop(s);
        let (_, _, items, _) = thread_snapshot(&p.core, &p.thread.id);
        let said = items.iter().filter(
            |i| matches!(&i.body, ItemBody::Notice { text, .. } if text.contains("process ended")),
        );
        assert_eq!(said.count(), usize::from(lost));
    }
}

/// A conversation picked up again only to be asked something is still there.
#[tokio::test]
async fn a_conversation_only_asked_about_is_still_resumed() {
    let mut p = Played::new(NEVER, |_| {}).await;
    p.send("go").await;
    let mut s = p.session().await;
    s.ready("S");
    s.turn(vec![]).await;
    p.until(turn_done).await;
    for effort in ["high", "low"] {
        p.set_effort(effort).await;
        s.is_ended().await;
        drop(s);
        s = p.asked_status().await;
        assert_eq!(s.cfg.resume.as_deref(), Some("S"));
    }
}

/// Nor does an agent the thread only looked in on take the conversation of
/// the one it goes back to.
#[tokio::test]
async fn another_agents_empty_conversation_leaves_the_first_ones() {
    let mut p = Played::new(NEVER, |_| {}).await;
    p.send("go").await;
    let mut s = p.session().await;
    s.ready("S");
    s.turn(vec![]).await;
    p.until(turn_done).await;
    // The one left is ended at once, and what it still says is lost.
    p.run_with(HarnessId::CLAUDE).await;
    s.is_ended().await;
    s.ends.emit(loft_harness::HarnessEvent::TurnStarted);
    drop(s);
    for ready in [true, false] {
        let mut other = p.asked_status().await;
        if ready {
            other.ready("C");
            p.until(|t, _| t.native_session_id.as_deref() == Some("C"))
                .await;
        }
        p.run_with(HarnessId::CODEX).await;
        other.is_ended().await;
        other.ready("late");
        drop(other);
        p.send("more").await;
        let mut s = p.session().await;
        assert_eq!(s.cfg.resume.as_deref(), Some("S"));
        s.turn(vec![]).await;
        p.until(turn_done).await;
        p.run_with(HarnessId::CLAUDE).await;
        s.is_ended().await;
    }
    let (_, turns, ..) = thread_snapshot(&p.core, &p.thread.id);
    assert_eq!(turns.len(), 3);
}

/// An agent that keeps the last mode it was given is told when the picked
/// one was taken back, also one that starts later or in a fork.
#[tokio::test]
async fn an_agent_hears_that_its_mode_was_taken_back() {
    let mut p = Played::new(SOON, |_| {}).await;
    let mut mode = Some(PermissionMode::FullAccess);
    for (left, next) in [(false, None), (true, None), (true, mode), (false, None)] {
        let set = Request::SetPermissionMode {
            thread_id: p.thread.id.clone(),
            mode,
            id: None,
            agent: None,
        };
        p.core.handle(set).await.unwrap();
        p.send("go").await;
        let mut s = p.session().await;
        assert_eq!((s.cfg.permission_mode, s.cfg.left_mode), (mode, left));
        s.ready("S");
        s.turn(vec![]).await;
        s.is_ended().await;
        mode = next;
    }

    // Taken back while another agent runs, then for the one gone back to: that
    // gets the mode the other was left with by its name, until the person says
    // otherwise.
    p.run_with(HarnessId::CLAUDE).await;
    let taken_back = Request::SetPermissionMode {
        thread_id: p.thread.id.clone(),
        mode: None,
        id: None,
        agent: None,
    };
    p.core.handle(taken_back.clone()).await.unwrap();
    p.run_with(HarnessId::CODEX).await;
    assert_eq!(p.now().permission_mode, Some(PermissionMode::AskAll));
    p.core.handle(taken_back).await.unwrap();
    p.send("go").await;
    let mut s = p.session().await;
    assert_eq!((s.cfg.permission_mode, s.cfg.left_mode), (None, true));
    s.turn(vec![]).await;
    s.is_ended().await;

    // A fork's first session may end before the agent is told.
    let fork = Request::ForkThread {
        thread_id: p.thread.id.clone(),
        harness: None,
        share_workspace: true,
        at_turn: None,
    };
    let Response::Forked { thread, .. } = p.core.handle(fork).await.unwrap() else {
        panic!()
    };
    p.thread = thread;
    for from in [Some("S"), None] {
        p.send("go").await;
        let mut s = p.session().await;
        assert_eq!(s.cfg.fork_from.as_deref(), from);
        assert!(s.cfg.left_mode);
        s.ready("F");
        s.turn(vec![]).await;
        s.is_ended().await;
    }
}

async fn pick(p: &Played, mode: Option<PermissionMode>, id: Option<&str>) -> CoreResult<Response> {
    p.core
        .handle(Request::SetPermissionMode {
            thread_id: p.thread.id.clone(),
            mode,
            id: id.map(str::to_owned),
            agent: None,
        })
        .await
}

/// One of the agent's own modes goes to it by its name; what it counts as is
/// what the agent's list says, never what the caller does.
#[tokio::test]
async fn an_agents_own_mode_is_picked_by_its_name() {
    let mut p = Played::new(SOON, |_| {}).await;
    let now = |p: &Played| (p.now().permission_mode, p.now().mode_id);
    let named = |id: &str| Some(id.to_owned());
    assert_eq!(now(&p), (Some(PermissionMode::Auto), None), "a new thread");
    let full = Some(PermissionMode::FullAccess);
    // One nobody knows counts as the least.
    for (id, level) in [
        ("yolo", PermissionMode::FullAccess),
        ("mine", PermissionMode::ReadOnly),
    ] {
        pick(&p, full, Some(id)).await.unwrap();
        assert_eq!(now(&p), (Some(level), named(id)));
    }
    let err = pick(&p, full, Some("gone")).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::BadRequest);
    assert_eq!(now(&p).1, named("mine"), "as it was");

    // At the start of a session, and in a running one.
    p.send("go").await;
    let mut s = p.session().await;
    assert_eq!(s.cfg.mode_id, named("mine"));
    assert_eq!(s.cfg.own_mode, None);
    s.ready("S");
    s.ends
        .emit(loft_harness::HarnessEvent::OwnMode("default".into()));
    let loft_harness::SessionCommand::StartTurn(_) = s.command().await else {
        panic!("not a message")
    };
    s.ends.emit(loft_harness::HarnessEvent::TurnStarted);
    pick(&p, None, Some("auto")).await.unwrap();
    let told = s.command().await;
    assert!(matches!(
        &told,
        loft_harness::SessionCommand::SetPermissionMode(m)
            if m.level == Some(PermissionMode::Auto) && m.id.as_deref() == Some("auto")
    ));
    s.ends.emit(completed());
    s.is_ended().await;
    drop(s);

    // The next one hears which mode the conversation began in, also after
    // the daemon started again.
    p.restart().await;
    p.send("more").await;
    let mut s = p.session().await;
    assert_eq!(s.cfg.mode_id, named("auto"));
    assert_eq!(s.cfg.own_mode, named("default"));
    s.turn(vec![]).await;
    s.is_ended().await;
    drop(s);

    // A thread its agent starts has the same one, but another agent only
    // its own for that level; as when the thread itself goes on with it.
    let spawn = |harness: &str| Request::SpawnThread {
        from: p.thread.id.clone(),
        prompt: "look around".into(),
        title: None,
        harness: Some(HarnessId(harness.into())),
        model: None,
        effort: None,
        permission_mode: None,
        worktree: false,
        top_level: false,
        chat: false,
    };
    for (harness, id) in [(HarnessId::CODEX, named("auto")), (HarnessId::CLAUDE, None)] {
        let Response::Thread { thread } = p.core.handle(spawn(harness)).await.unwrap() else {
            panic!()
        };
        assert_eq!(thread.permission_mode, Some(PermissionMode::Auto));
        assert_eq!(thread.mode_id, id, "{harness}");
    }
    p.run_with(HarnessId::CLAUDE).await;
    assert_eq!(now(&p), (Some(PermissionMode::Auto), None));
}

/// What a step gave can come after its turn, or in a later one.
#[tokio::test]
async fn a_step_that_ends_after_its_turn_keeps_what_it_gave() {
    use loft_harness::{HarnessEvent, ToolResult};
    let step = |id: &str| HarnessEvent::ItemStarted {
        native_id: id.into(),
        body: ItemBody::ToolCall {
            tool: "Shell".into(),
            tool_kind: loft_protocol::ToolKind::Command,
            title: "serve".into(),
            input: serde_json::json!({}),
            output: None,
            is_error: false,
            images: vec![],
        },
        parent: None,
    };
    let end = |id: &str, output: &str| HarnessEvent::ItemCompleted {
        native_id: id.into(),
        body: None,
        tool_result: Some(ToolResult {
            output: output.into(),
            is_error: false,
            images: vec![],
        }),
        status: ItemStatus::Completed,
    };
    let gave = |p: &Played| -> Vec<Option<String>> {
        let (_, _, items, _) = thread_snapshot(&p.core, &p.thread.id);
        let of = |item: loft_protocol::Item| match item.body {
            ItemBody::ToolCall { output, .. } => {
                assert_eq!(item.status, ItemStatus::Completed);
                Some(output)
            }
            _ => None,
        };
        items.into_iter().filter_map(of).collect()
    };
    let title = |s: &str| HarnessEvent::Title(s.into());
    let mut p = Played::new(NEVER, |_| {}).await;
    p.send("go").await;
    let mut s = p.session().await;
    let gone = HarnessEvent::ItemCompleted {
        native_id: "b".into(),
        body: None,
        tool_result: None,
        status: ItemStatus::Completed,
    };
    let part = HarnessEvent::ItemDelta {
        native_id: "b".into(),
        channel: loft_protocol::DeltaChannel::Output,
        text: "t".into(),
    };
    s.turn(vec![step("a"), step("b"), part, gone]).await;
    p.until(turn_done).await;
    assert_eq!(gave(&p), [None, Some("t".into())]);
    s.says(vec![end("a", "one"), title("said")]);
    p.until(|t, _| t.title == "said").await;
    assert_eq!(gave(&p), [Some("one".into()), Some("t".into())]);
    // An id used again is the new step's.
    p.send("more").await;
    s.turn(vec![step("a"), end("a", "new"), end("b", "two")])
        .await;
    s.says(vec![title("more")]);
    p.until(|t, _| t.title == "more").await;
    let now = ["one", "two", "new"].map(|o| Some(o.to_owned()));
    assert_eq!(gave(&p), now);
}

/// `PlayedHarness`, but its list of modes takes until the test says so.
struct ListsLate {
    played: PlayedHarness,
    begun: Arc<tokio::sync::Notify>,
    go: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
}

impl Harness for ListsLate {
    fn id(&self) -> HarnessId {
        self.played.id()
    }

    fn capabilities(&self) -> loft_harness::Capabilities {
        self.played.capabilities()
    }

    fn open_session(
        &self,
        cfg: loft_harness::SessionConfig,
    ) -> anyhow::Result<loft_harness::SessionHandle> {
        self.played.open_session(cfg)
    }

    fn list_models(
        &self,
        env: &HashMap<String, String>,
        binary: Option<PathBuf>,
    ) -> anyhow::Result<loft_harness::Offered> {
        self.begun.notify_one();
        self.go.lock().unwrap().recv()?;
        self.played.list_models(env, binary)
    }
}

/// A mode is the agent's that it was picked for. The thread may get another
/// one before the pick arrives, or while the first one's list is looked up.
#[tokio::test]
async fn a_mode_never_lands_on_another_agent() {
    let mut p = Played::new(NEVER, |_| {}).await;
    let refused = |answer: CoreResult<Response>| {
        assert_eq!(answer.unwrap_err().code, ErrorCode::Conflict);
    };
    let is = |p: &Played| (p.now().permission_mode, p.now().mode_id);
    let asks = (Some(PermissionMode::AskAll), None);
    pick(&p, asks.0, None).await.unwrap();
    p.run_with(HarnessId::CLAUDE).await;
    for (mode, id) in [
        (None, Some("auto")),
        (Some(PermissionMode::Auto), None),
        (None, None),
    ] {
        let late = Request::SetPermissionMode {
            thread_id: p.thread.id.clone(),
            mode,
            id: id.map(str::to_owned),
            agent: Some(HarnessId(HarnessId::CODEX.into())),
        };
        refused(p.core.handle(late).await);
        assert_eq!(is(&p), asks);
    }

    // Also where the one who picks doesn't say whose it is.
    p.run_with(HarnessId::CODEX).await;
    let begun = Arc::new(tokio::sync::Notify::new());
    let (lists, go) = std::sync::mpsc::channel();
    p.core.shutdown().await;
    p.core = Core::new(
        Store::open(&p._dir.path().join("db.sqlite")).unwrap(),
        vec![
            Arc::new(ListsLate {
                played: PlayedHarness(HarnessId::CODEX, p.played.clone()),
                begun: begun.clone(),
                go: std::sync::Mutex::new(go),
            }),
            Arc::new(PlayedHarness(HarnessId::CLAUDE, p.played.clone())),
        ],
        CoreOptions {
            config: p.config.clone(),
            ..Default::default()
        },
    );
    let (picked, ()) = tokio::join!(pick(&p, None, Some("auto")), async {
        begun.notified().await;
        p.run_with(HarnessId::CLAUDE).await;
        lists.send(()).unwrap();
    });
    refused(picked);
    assert_eq!(is(&p), asks);
}

/// Whatever new threads of the other agent may do.
#[tokio::test]
async fn a_fork_to_another_agent_may_do_no_more_than_its_thread() {
    use PermissionMode::*;
    let full = |opts: &mut CoreOptions| {
        for agent in [
            &mut opts.config.harness.claude,
            &mut opts.config.harness.codex,
        ] {
            agent.default_permission_mode = Some("full-access".into());
        }
    };
    let mut p = Played::new(NEVER, full).await;
    p.send("go").await;
    p.session().await.turn(vec![]).await;
    p.until(turn_done).await;
    let fork = async |p: &Played, harness: &str| {
        let fork = Request::ForkThread {
            thread_id: p.thread.id.clone(),
            harness: Some(HarnessId(harness.into())),
            share_workspace: true,
            at_turn: None,
        };
        let Response::Forked { thread, .. } = p.core.handle(fork).await.unwrap() else {
            panic!()
        };
        (thread.permission_mode, thread.mode_id, thread.mode_open)
    };
    for level in [ReadOnly, AskAll, Auto, FullAccess] {
        pick(&p, Some(level), None).await.unwrap();
        let there = fork(&p, HarnessId::CLAUDE).await;
        assert_eq!(there, (Some(level), None, false));
    }
    // Left to itself, by settings that nobody here has read.
    pick(&p, None, None).await.unwrap();
    let there = fork(&p, HarnessId::CLAUDE).await;
    assert_eq!(there, (Some(AskAll), None, false));

    // The turn it forks from is the first agent's, but what is picked now is
    // the second one's.
    p.run_with(HarnessId::CLAUDE).await;
    pick(&p, None, Some("auto")).await.unwrap();
    let there = fork(&p, HarnessId::CODEX).await;
    assert_eq!(there, (Some(Auto), None, false));
    let there = fork(&p, HarnessId::CLAUDE).await;
    assert_eq!(there, (Some(Auto), Some("auto".into()), false));
}

async fn fork_of(p: &Played) -> Thread {
    let fork = Request::ForkThread {
        thread_id: p.thread.id.clone(),
        harness: None,
        share_workspace: true,
        at_turn: None,
    };
    match p.core.handle(fork).await.unwrap() {
        Response::Forked { thread, .. } => thread,
        other => panic!("{other:?}"),
    }
}

/// Where the turn ends that it was forked in, its agent says only later.
#[tokio::test]
async fn a_fork_of_a_thread_at_work_goes_on_from_the_end_of_that_turn() {
    use loft_harness::{HarnessEvent, SessionCommand};
    let at = |marker: &str| HarnessEvent::TurnMarker {
        native_turn: marker.into(),
    };
    let mut p = Played::new(NEVER, |_| {}).await;
    p.send("go").await;
    let mut s = p.session().await;
    s.ready("first");
    let SessionCommand::StartTurn(_) = s.command().await else {
        panic!("not a message")
    };
    s.says(vec![HarnessEvent::TurnStarted]);
    p.until(|t, _| t.native_session_id.is_some()).await;
    let forks = [fork_of(&p).await, fork_of(&p).await];
    s.says(vec![at("end"), completed()]);
    p.until(turn_done).await;
    p.send("and more").await;
    s.turn(vec![at("later")]).await;
    p.until(|_, turns| turns.len() == 2 && turns[1].status.is_terminal())
        .await;

    // Also once that one is gone.
    for (fork, is_there) in forks.iter().zip([true, false]) {
        if !is_there {
            p.core.delete_thread(&p.thread.id).await.unwrap();
        }
        p.core
            .handle(says(&fork.id, "And then?", None))
            .await
            .unwrap();
        let cfg = p.session().await.cfg;
        let from = (cfg.fork_from.as_deref(), cfg.fork_at.as_deref());
        assert_eq!(from, (Some("first"), Some("end")), "{is_there}");
    }
}

async fn gives(p: &Played, thread: &ThreadId, agent: &str) {
    let to = Request::SetThreadHarness {
        thread_id: thread.clone(),
        harness: HarnessId(agent.into()),
        model: None,
        effort: None,
    };
    p.core.handle(to).await.unwrap();
}

/// What the agent of `thread`, which starts now, is told with this message.
async fn is_told(p: &mut Played, thread: &ThreadId) -> (loft_harness::SessionConfig, String) {
    let before = thread_snapshot(&p.core, thread).1.len();
    let send = says(thread, "And the door?", None);
    p.core.handle(send).await.unwrap();
    let mut s = p.session().await;
    let input = s.turn(vec![]).await;
    wait_for(&p.core, thread, |t, turns| {
        turns.len() > before && turn_done(t, turns)
    })
    .await;
    (s.cfg, format!("{} {:?}", input.text, input.handoff))
}

/// A fork's agent has all of the chat, but another one was never there.
#[tokio::test]
async fn a_fork_that_gets_another_agent_first_brings_what_was_said() {
    let mut p = Played::new(NEVER, |_| {}).await;
    p.send("Paint the shed green").await;
    let mut s = p.session().await;
    s.ready("first");
    s.turn(vec![]).await;
    p.until(turn_done).await;
    let (fork, back) = (fork_of(&p).await, fork_of(&p).await);
    // Back before anyone has worked, all is as it was.
    for fork in [&fork, &back] {
        gives(&p, &fork.id, HarnessId::CLAUDE).await;
        assert_eq!(p.core.load_thread(&fork.id).unwrap().parent, fork.parent);
    }
    gives(&p, &back.id, HarnessId::CODEX).await;
    let (cfg, told) = is_told(&mut p, &back.id).await;
    assert_eq!(cfg.fork_from.as_deref(), Some("first"));
    assert!(!told.contains("shed"), "{told}");

    let (cfg, told) = is_told(&mut p, &fork.id).await;
    assert_eq!(cfg.fork_from, None);
    assert!(told.contains("Paint the shed green"), "{told}");
    assert!(told.contains("And the door?"), "{told}");
    let parent = p.core.load_thread(&fork.id).unwrap().parent.unwrap();
    assert_eq!(parent.kind, loft_protocol::ForkKind::Handoff);
    assert_eq!(parent.source, None);
}

/// The same once the original is gone, whatever came between.
#[tokio::test]
async fn a_fork_that_gets_another_agent_later_brings_what_was_said() {
    use loft_harness::{HarnessEvent, SessionCommand};
    let forks = async |p: &Played, from: &ThreadId, agent: &str| {
        let fork = Request::ForkThread {
            thread_id: from.clone(),
            harness: Some(HarnessId(agent.into())),
            share_workspace: true,
            at_turn: None,
        };
        match p.core.handle(fork).await.unwrap() {
            Response::Forked { thread, .. } => thread.id,
            other => panic!("{other:?}"),
        }
    };
    let (codex, claude) = (HarnessId::CODEX, HarnessId::CLAUDE);
    let mut p = Played::new(NEVER, |_| {}).await;
    p.send("Paint the shed green").await;
    let mut s = p.session().await;
    s.ready("first");
    s.turn(vec![]).await;
    p.until(turn_done).await;
    let first = p.thread.id.clone();
    let never = forks(&p, &first, codex).await;
    let failed = forks(&p, &first, codex).await;
    let begun = forks(&p, &first, codex).await;
    let of_begun_early = forks(&p, &begun, codex).await;

    for (fork, status) in [
        (&failed, TurnStatus::Failed),
        (&begun, TurnStatus::Completed),
    ] {
        let send = says(fork, "Only the roof", None);
        p.core.handle(send).await.unwrap();
        let mut s = p.session().await;
        s.ready("second");
        let SessionCommand::StartTurn(_) = s.command().await else {
            panic!("not a message")
        };
        let ends = HarnessEvent::TurnCompleted {
            status,
            usage: None,
            error: None,
        };
        s.says(vec![HarnessEvent::TurnStarted, ends]);
        wait_for(&p.core, fork, turn_done).await;
    }
    let mut all = vec![
        ("of one, for another agent", forks(&p, &never, claude).await),
        ("of a failed one", forks(&p, &failed, claude).await),
        ("of one that began", forks(&p, &begun, claude).await),
        ("of one", forks(&p, &never, codex).await),
        ("of one that began later", of_begun_early.clone()),
        ("that never began", never),
        ("whose first turn failed", failed),
        ("that began", begun),
    ];
    p.core.delete_thread(&first).await.unwrap();
    all.push(("of one, later", forks(&p, &all[5].1, claude).await));
    for (what, fork) in all {
        gives(&p, &fork, claude).await;
        let (cfg, told) = is_told(&mut p, &fork).await;
        assert_eq!(cfg.fork_from, None, "{what}");
        assert!(told.contains("Paint the shed green"), "{what}: {told}");
        let is_first = p.core.with_store(|s| s.items(&fork)).unwrap();
        let is_first = matches!(is_first[0].body, ItemBody::ContextSummary { .. });
        assert!(is_first, "{what}");
        if fork == of_begun_early {
            assert!(!told.contains("Only the roof"), "{told}");
        }
    }
}

/// Full access let the project's files in unasked. An agent that says it
/// works in less starts again, and the person is asked.
#[tokio::test]
async fn an_agent_that_leaves_full_access_starts_again_without_the_projects_files() {
    use loft_harness::{HarnessEvent, brought::ProjectFiles, modes::Picked};
    let mut p = Played::new(NEVER, |_| {}).await;
    let file = r#"{"servers": {"db": {"command": "serve"}}}"#;
    std::fs::write(std::path::Path::new(&p.thread.cwd).join("agent.json"), file).unwrap();
    let full = Some(PermissionMode::FullAccess);
    pick(&p, full, None).await.unwrap();
    p.send("go").await;
    let mut s = p.session().await;
    assert_eq!(s.cfg.project_files, ProjectFiles::Allowed);
    let says = |asked: &Picked, level, id: &str| {
        let now = Picked {
            level,
            id: Some(id.into()),
            ..Default::default()
        };
        let asked = asked.clone();
        (now.clone(), HarnessEvent::InMode { asked, now })
    };
    let asked = Picked {
        level: full,
        ..Default::default()
    };
    // By another name it is still that.
    let (now, still) = says(&asked, full, "yolo");
    s.turn(vec![still]).await;
    p.until(turn_done).await;
    p.send("more").await;
    let (_, less) = says(&now, Some(PermissionMode::Auto), "auto");
    s.turn(vec![less]).await;
    s.is_ended().await;
    drop(s);
    assert_eq!(p.now().permission_mode, Some(PermissionMode::Auto));
    p.send("and more").await;
    p.until(|t, _| t.status == ThreadStatus::WaitingApproval)
        .await;
    assert!(p.sessions.try_recv().is_err(), "started before the answer");
}

/// The modes a session reports are kept for the picker.
#[tokio::test]
async fn a_sessions_modes_are_offered() {
    let mut p = Played::new(NEVER, |_| {}).await;
    p.send("go").await;
    let mut s = p.session().await;
    let modes = vec![
        loft_protocol::ModeInfo {
            id: Some("reviewer".into()),
            ..Default::default()
        };
        2
    ];
    s.turn(vec![loft_harness::HarnessEvent::ModesAvailable(modes)])
        .await;
    p.until(turn_done).await;
    pick(&p, None, Some("reviewer")).await.unwrap();
    assert_eq!(p.now().permission_mode, Some(PermissionMode::ReadOnly));
    assert!(pick(&p, None, Some("mine")).await.is_err());
    let list = Request::ListModels {
        harness: HarnessId(HarnessId::CODEX.into()),
        refresh: false,
    };
    let offered = |answer| match answer {
        Response::Models { modes, .. } => modes.into_iter().filter_map(|m| m.id).collect(),
        other => panic!("{other:?}"),
    };
    let ids: Vec<String> = offered(p.core.handle(list.clone()).await.unwrap());
    assert_eq!(ids, ["default", "auto", "mine", "yolo", "plan"], "asked");

    // Those of one conversation aren't what the agent has everywhere.
    let here = loft_protocol::ModeInfo {
        id: Some("only here".into()),
        level: Some(PermissionMode::AskAll),
        ..Default::default()
    };
    s.says(vec![loft_harness::HarnessEvent::ModesAvailable(vec![here])]);
    p.until(|t, _| {
        let own = t.harness_sessions.get(HarnessId::CODEX);
        let ids = own.map(|s| s.modes.iter().filter_map(|m| m.id.as_deref()).collect());
        ids.is_some_and(|ids: Vec<_>| ids == ["only here"])
    })
    .await;
    pick(&p, None, Some("only here")).await.unwrap();
    assert_eq!(p.now().permission_mode, Some(PermissionMode::AskAll));
    assert!(pick(&p, None, Some("mine")).await.is_err());
    let again: Vec<String> = offered(p.core.handle(list).await.unwrap());
    assert_eq!(again, ids);
}

/// The mode the agent says it really works in is what the thread shows,
/// unless the person picked another meanwhile.
#[tokio::test]
async fn a_thread_shows_the_mode_its_agent_works_in() {
    use loft_harness::{HarnessEvent, modes::Picked};
    let auto = Some(PermissionMode::Auto);
    let mut p = Played::new(NEVER, |_| {}).await;
    assert!(p.now().mode_open, "nobody picked one");
    p.send("go").await;
    let mut s = p.session().await;
    assert!(s.cfg.mode_open);
    let picked = |level, id: Option<&str>, open| Picked {
        level,
        id: id.map(str::to_owned),
        open,
        unsure: false,
    };
    let now = |p: &Played| {
        let t = p.now();
        Picked {
            unsure: t.mode_unsure,
            ..picked(t.permission_mode, t.mode_id.as_deref(), t.mode_open)
        }
    };
    let own = picked(Some(PermissionMode::AskAll), Some("default"), true);
    s.turn(vec![HarnessEvent::InMode {
        asked: picked(auto, None, true),
        now: own.clone(),
    }])
    .await;
    p.until(turn_done).await;
    assert_eq!(now(&p), own);

    // A fork is in the same one; with another agent in one that allows as much.
    let mut forks = Vec::new();
    for harness in [HarnessId::CODEX, HarnessId::CLAUDE] {
        let fork = Request::ForkThread {
            thread_id: p.thread.id.clone(),
            harness: Some(HarnessId(harness.into())),
            share_workspace: true,
            at_turn: None,
        };
        let Response::Forked { thread, .. } = p.core.handle(fork).await.unwrap() else {
            panic!()
        };
        let (level, id) = (thread.permission_mode, thread.mode_id.as_deref());
        forks.push(picked(level, id, thread.mode_open));
    }
    let as_much = picked(Some(PermissionMode::AskAll), None, false);
    assert_eq!(forks, [own, as_much]);

    // What was said of the mode before the pick doesn't undo it.
    pick(&p, None, Some("mine")).await.unwrap();
    let mine = Picked {
        unsure: true,
        ..picked(Some(PermissionMode::ReadOnly), Some("mine"), false)
    };
    assert_eq!(now(&p), mine);
    let nothing = picked(None, None, false);
    s.ends.emit(HarnessEvent::InMode {
        asked: picked(auto, None, true),
        now: nothing.clone(),
    });
    s.ends.emit(HarnessEvent::Title("said".into()));
    p.until(|t, _| t.title == "said").await;
    assert_eq!(now(&p), mine);

    // Nor is another agent put in it.
    p.run_with(HarnessId::CLAUDE).await;
    let level = picked(Some(PermissionMode::ReadOnly), None, false);
    assert_eq!(now(&p), level);

    // One nobody picked, of an agent that doesn't say which it is: the next
    // agent goes on asking, rather than in whatever it has by itself.
    let mut p = Played::new(NEVER, |_| {}).await;
    p.send("go").await;
    p.session()
        .await
        .turn(vec![HarnessEvent::InMode {
            asked: picked(auto, None, true),
            now: picked(None, None, true),
        }])
        .await;
    p.until(turn_done).await;
    assert_eq!(now(&p), picked(None, None, true));
    p.run_with(HarnessId::CLAUDE).await;
    let asks = picked(Some(PermissionMode::AskAll), None, false);
    assert_eq!(now(&p), asks);
}

/// An approved plan ends planning: only in a mode that is for it, or asks
/// more than was allowed.
#[tokio::test]
async fn an_approved_plan_leaves_only_a_mode_for_planning() {
    use loft_harness::{HarnessEvent, SessionCommand};
    let mut p = Played::new(NEVER, |_| {}).await;
    p.send("go").await;
    let mut s = p.session().await;
    assert!(matches!(s.command().await, SessionCommand::StartTurn(_)));
    s.ends.emit(HarnessEvent::TurnStarted);
    let (once, session) = (DecisionKind::AllowOnce, DecisionKind::AllowSession);
    use PermissionMode::*;
    for (n, (id, decision, level, now)) in [
        ("plan", once, AskAll, None),
        ("plan", session, AcceptEdits, None),
        ("mine", session, ReadOnly, Some("mine")),
        ("default", once, AskAll, Some("default")),
        ("default", session, AcceptEdits, None),
        ("yolo", once, FullAccess, Some("yolo")),
        ("plan", DecisionKind::Deny, ReadOnly, Some("plan")),
    ]
    .into_iter()
    .enumerate()
    {
        pick(&p, None, Some(id)).await.unwrap();
        s.command().await;
        s.ends.emit(HarnessEvent::RequestOpened {
            native_id: format!("r{n}"),
            kind: loft_protocol::RequestKind::Plan,
            title: "a plan".into(),
            detail: serde_json::json!({}),
            options: vec![once, session, DecisionKind::Deny],
            related_item: None,
        });
        let open = |core: &Core| {
            let (.., requests) = thread_snapshot(core, &p.thread.id);
            let mut open = requests.into_iter();
            open.rfind(|r| r.status == RequestStatus::Open)
        };
        p.until(|_, _| open(&p.core).is_some()).await;
        let answer = Request::RespondRequest {
            thread_id: p.thread.id.clone(),
            request_id: open(&p.core).unwrap().id,
            decision,
            reply: None,
        };
        p.core.handle(answer).await.unwrap();
        assert!(matches!(s.command().await, SessionCommand::Respond { .. }));
        let is = (p.now().permission_mode, p.now().mode_id);
        assert_eq!(is, (Some(level), now.map(str::to_owned)), "{id}");
        if decision != DecisionKind::Deny {
            let SessionCommand::SetPermissionMode(told) = s.command().await else {
                panic!("not told of its mode")
            };
            assert_eq!((told.level, told.id), is, "{id}");
        }
    }
}

/// A note for the agent goes with the next message until the agent did
/// something with it.
#[tokio::test]
async fn a_note_the_agent_never_saw_is_said_again() {
    use loft_harness::{HarnessEvent, SessionCommand};
    let mut p = Played::new(NEVER, |_| {}).await;
    git(p._dir.path(), &["init", "-q", "-b", "main"]);
    std::fs::write(p._dir.path().join("a.txt"), "one").unwrap();
    p.send("go").await;
    let mut s = p.session().await;
    let mut n = 0;
    // What each message said, and whether the agent did anything after it.
    let mut hears = async |p: &Played, says: Option<&str>| {
        let SessionCommand::StartTurn(input) = s.command().await else {
            panic!("not a message")
        };
        s.ends.emit(HarnessEvent::TurnStarted);
        n += 1;
        if let Some(text) = says {
            s.ends.emit(HarnessEvent::ItemCompleted {
                native_id: format!("m{n}"),
                body: Some(ItemBody::AssistantMessage { text: text.into() }),
                status: ItemStatus::Completed,
                tool_result: None,
            });
        }
        s.ends.emit(HarnessEvent::TurnCompleted {
            status: if n == 1 {
                TurnStatus::Completed
            } else {
                TurnStatus::Failed
            },
            usage: None,
            error: None,
        });
        p.until(|_, turns| turns.len() == n && turns[n - 1].status.is_terminal())
            .await;
        input.text
    };
    hears(&p, None).await;
    std::fs::write(p._dir.path().join("a.txt"), "two").unwrap();
    let (_, turns, ..) = thread_snapshot(&p.core, &p.thread.id);
    p.core
        .handle(Request::RevertTurn {
            thread_id: p.thread.id.clone(),
            turn_id: turns[0].id.clone(),
        })
        .await
        .unwrap();
    for (says, noted) in [(None, true), (Some("working on it"), true), (None, false)] {
        p.send("on").await;
        let text = hears(&p, says).await;
        assert_eq!(text.contains("reverted"), noted, "{text}");
        assert!(text.ends_with("on"), "{text}");
    }
}

/// An agent has another thread do something only if that one surely may do no
/// more than itself.
#[tokio::test]
async fn a_mode_of_unknown_reach_counts_as_the_most() {
    let p = Played::new(NEVER, |_| {}).await;
    pick(&p, None, Some("default")).await.unwrap();
    let create = Request::CreateThread {
        project_id: p.thread.project_id.clone(),
        harness: p.thread.harness.clone(),
        title: None,
    };
    let Response::Thread { thread: other } = p.core.handle(create).await.unwrap() else {
        panic!()
    };
    let me = p.thread.id.clone();
    for (own, others, may) in [
        ("default", "default", true),
        ("default", "plan", true),
        ("default", "yolo", false),
        ("default", "mine", false),
        ("mine", "mine", true),
        ("mine", "default", false),
        // As low by its name's level, but nobody knows.
        ("plan", "mine", false),
        ("mine", "plan", true),
        ("yolo", "mine", true),
    ] {
        for (thread, id) in [(&me, own), (&other.id, others)] {
            let set = Request::SetPermissionMode {
                thread_id: thread.clone(),
                mode: None,
                id: Some(id.into()),
                agent: None,
            };
            p.core.handle(set).await.unwrap();
        }
        let to = thread_snapshot(&p.core, &other.id).0;
        let answer = p.core.check_agent_reaches(&me, &to, "the other thread");
        let refused = matches!(&answer, Err(e) if e.code == ErrorCode::Forbidden);
        assert_eq!(refused, !may, "{own} to {others}: {answer:?}");
    }
    // Left to the agent, which hasn't said it yet.
    let mut fresh = thread_snapshot(&p.core, &other.id).0;
    fresh.permission_mode = Some(PermissionMode::AskAll);
    (fresh.mode_open, fresh.mode_unsure) = (true, false);
    for (session, reach) in [
        (None, PermissionMode::FullAccess),
        (Some("one"), PermissionMode::AskAll),
    ] {
        fresh.native_session_id = session.map(Into::into);
        assert_eq!(crate::agent_limits::thread_reach(&fresh), reach);
    }
}

/// An agent that may do more than its mode says is taken to, also after the
/// daemon started again.
#[tokio::test]
async fn a_mode_that_may_allow_more_is_remembered_as_one() {
    use loft_harness::{HarnessEvent, modes::Picked};
    let mut p = Played::new(NEVER, |_| {}).await;
    let ask = Some(PermissionMode::AskAll);
    pick(&p, ask, None).await.unwrap();
    p.send("go").await;
    let asked = Picked {
        level: ask,
        ..Default::default()
    };
    let now = Picked {
        id: Some("build".into()),
        unsure: true,
        ..asked.clone()
    };
    let mut s = p.session().await;
    s.turn(vec![HarnessEvent::InMode { asked, now }]).await;
    p.until(turn_done).await;
    drop(s);
    for again in [false, true] {
        if again {
            p.restart().await;
        }
        let t = p.now();
        assert_eq!((t.permission_mode, t.mode_unsure), (ask, true), "{again}");
        assert_eq!(
            crate::agent_limits::thread_reach(&t),
            PermissionMode::FullAccess
        );
    }
    // With a mode that is known it is no longer so.
    pick(&p, None, Some("default")).await.unwrap();
    assert!(!p.now().mode_unsure);
}

/// Picked before the first message, it holds for another agent too. One that
/// nobody picked is that agent's own default.
#[tokio::test]
async fn a_mode_picked_first_stays_with_another_agent() {
    use PermissionMode::*;
    for (mode, id, is, open) in [
        (None, None, Some(Auto), true),
        (Some(ReadOnly), None, Some(ReadOnly), false),
        (Some(Auto), None, Some(Auto), false),
        (None, Some("plan"), Some(ReadOnly), false),
        (None, Some("yolo"), Some(FullAccess), false),
    ] {
        let p = Played::new(NEVER, |_| {}).await;
        if mode.is_some() || id.is_some() {
            pick(&p, mode, id).await.unwrap();
        }
        p.run_with(HarnessId::CLAUDE).await;
        let t = p.now();
        assert_eq!(
            (t.permission_mode, t.mode_open),
            (is, open),
            "{mode:?} {id:?}"
        );
        assert_eq!(t.mode_id, None);
    }
}

/// An agent's list of modes is kept only as far as it fits.
#[tokio::test]
async fn an_endless_list_of_modes_is_cut() {
    let mut p = Played::new(NEVER, |_| {}).await;
    p.send("go").await;
    let mut s = p.session().await;
    let mode = |id: String| loft_protocol::ModeInfo {
        name: id.repeat(100),
        id: Some(id),
        ..Default::default()
    };
    let modes = (0..5000).map(|n| mode(format!("m{n}")));
    let long = mode("x".repeat(1 << 16));
    let modes = std::iter::once(long).chain(modes).collect();
    s.turn(vec![loft_harness::HarnessEvent::ModesAvailable(modes)])
        .await;
    p.until(turn_done).await;
    let kept = p.core.modes(&HarnessId(HarnessId::CODEX.into()));
    assert!((1..100).contains(&kept.len()), "{}", kept.len());
    assert!(kept.iter().all(|m| m.name.len() < 100));
    assert!(kept[0].id.as_ref().unwrap().len() < 100);
}

/// A message that was stopped before it reached the agent takes along what
/// the agent must know of the talk before, the next time.
#[tokio::test]
async fn a_message_that_never_went_out_leaves_its_handoff_to_the_next() {
    use loft_harness::{HarnessEvent, SessionCommand};
    for unsent in [true, false] {
        let mut p = Played::new(NEVER, |_| {}).await;
        p.send("remember this").await;
        p.session().await.turn(vec![]).await;
        p.until(turn_done).await;
        p.run_with(HarnessId::CLAUDE).await;
        p.send("and now").await;
        let mut s = p.session().await;
        let SessionCommand::StartTurn(input) = s.command().await else {
            panic!("not a message")
        };
        assert!(input.handoff.is_some());
        s.ready("S");
        s.ends.emit(HarnessEvent::TurnStarted);
        if unsent {
            s.ends.emit(HarnessEvent::Unsent);
        }
        s.ends.emit(HarnessEvent::TurnCompleted {
            status: TurnStatus::Interrupted,
            usage: None,
            error: None,
        });
        p.until(|_, turns| turns.len() == 2 && turns[1].status.is_terminal())
            .await;
        p.send("again").await;
        // A session that never got anything is opened anew.
        let next = loop {
            match s.command().await {
                SessionCommand::StartTurn(input) => break input,
                SessionCommand::Shutdown => {
                    drop(s);
                    s = p.session().await;
                }
                _ => {}
            }
        };
        assert_eq!(next.handoff.is_some(), unsent);
    }
}

/// The person's own name for a thread stays, though it is what they write
/// first.
#[tokio::test]
async fn a_name_that_is_also_the_first_message_stays() {
    let mut p = Played::new(NEVER, |_| {}).await;
    rename(&p, "fix the login").await;
    p.send("fix the login").await;
    let mut s = p.session().await;
    let title = loft_harness::HarnessEvent::Title("Theirs".into());
    assert_eq!(s.turn(vec![title]).await.name_for, None);
    p.until(turn_done).await;
    assert_eq!(p.now().title, "fix the login");
}

/// The same for one whose process ended by itself before the first message.
#[tokio::test]
async fn a_process_that_ended_before_the_first_message_is_not_resumed() {
    let mut p = Played::new(NEVER, |_| {}).await;
    let s = p.asked_status().await;
    s.ready("S");
    p.until(|t, _| t.native_session_id.is_some()).await;
    drop(s);
    p.until(|t, _| t.native_session_id.is_none()).await;
    p.send("first").await;
    assert_eq!(p.session().await.cfg.resume, None);
}

/// A thread an agent started without a title takes one from its own agent.
#[tokio::test]
async fn a_spawned_thread_takes_its_agents_title() {
    for named in [None, Some("Theirs to do")] {
        let mut p = Played::new(NEVER, |_| {}).await;
        let Response::Thread { thread } = p
            .core
            .handle(Request::SpawnThread {
                from: p.thread.id.clone(),
                prompt: "look into the login\nand fix it".into(),
                title: named.map(str::to_owned),
                harness: None,
                model: None,
                effort: None,
                permission_mode: None,
                worktree: false,
                top_level: false,
                chat: false,
            })
            .await
            .unwrap()
        else {
            panic!()
        };
        p.thread = thread;
        let mut s = p.session().await;
        let title = loft_harness::HarnessEvent::Title("Login".into());
        assert_eq!(
            s.turn(vec![title]).await.name_for.is_some(),
            named.is_none()
        );
        p.until(turn_done).await;
        assert_eq!(p.now().title, named.unwrap_or("Login"));
    }
}

#[test]
fn each_agent_has_its_own_idle_time() {
    let mut config = loft_config::Config::default();
    config.harness.codex.idle_timeout_minutes = 3;
    config.harness.claude.idle_timeout_minutes = 0;
    config.harness.copilot.idle_timeout_minutes = u64::MAX;
    let time = |id: &str| {
        crate::thread::idle_time(&config, &HarnessId(id.into())).map(|time| time.as_secs())
    };
    assert_eq!(time(HarnessId::CODEX), Some(180));
    assert_eq!(time(HarnessId::CLAUDE), None);
    assert_eq!(time(HarnessId::OPENCODE), Some(600));
    assert_eq!(time(HarnessId::COPILOT), Some(525_600 * 60));
}

#[test]
fn project_thread_uses_45s_idle_rest_and_coordinator_keeps_config() {
    use loft_protocol::{StartedBy, ThreadRole};
    let mut config = loft_config::Config::default();
    let codex = HarnessId(HarnessId::CODEX.into());
    let active_thread = Some(ThreadRole::Thread {
        number: 1,
        started_by: StartedBy::Coordinator,
        resolved: false,
    });
    let finished_thread = Some(ThreadRole::Thread {
        number: 2,
        started_by: StartedBy::Coordinator,
        resolved: true,
    });
    let coordinator = Some(ThreadRole::Coordinator);

    assert_eq!(
        crate::thread::PROJECT_THREAD_IDLE_REST,
        Duration::from_secs(45)
    );
    // Unfinished project thread (not reported done) keeps normal 10 min timeout.
    assert_eq!(
        crate::thread::rest_duration(None, &config, active_thread, &codex, false),
        Some(Duration::from_secs(600))
    );
    // Manual resolution WITHOUT an accepted completion report also keeps 10 min timeout.
    assert_eq!(
        crate::thread::rest_duration(None, &config, finished_thread, &codex, false),
        Some(Duration::from_secs(600))
    );
    // Accepted completion report on a project thread uses 45s on default config.
    assert_eq!(
        crate::thread::rest_duration(None, &config, active_thread, &codex, true),
        Some(Duration::from_secs(45))
    );
    assert_eq!(
        crate::thread::rest_duration(None, &config, finished_thread, &codex, true),
        Some(Duration::from_secs(45))
    );
    // Coordinators and standalone chats always keep the configured timeout.
    assert_eq!(
        crate::thread::rest_duration(None, &config, coordinator, &codex, true),
        Some(Duration::from_secs(600))
    );
    assert_eq!(
        crate::thread::rest_duration(None, &config, None, &codex, true),
        Some(Duration::from_secs(600))
    );

    // Explicit `CoreOptions.idle_timeout` override is always respected.
    let custom = Some(Duration::from_secs(120));
    assert_eq!(
        crate::thread::rest_duration(custom, &config, finished_thread, &codex, true),
        custom
    );
    assert_eq!(
        crate::thread::rest_duration(custom, &config, coordinator, &codex, false),
        custom
    );

    // Positive explicit per-harness settings are preserved, never capped at 45s.
    config.harness.codex.idle_timeout_minutes = 3;
    assert_eq!(
        crate::thread::rest_duration(None, &config, finished_thread, &codex, true),
        Some(Duration::from_secs(180))
    );
    assert_eq!(
        crate::thread::rest_duration(None, &config, coordinator, &codex, false),
        Some(Duration::from_secs(180))
    );

    // Explicitly setting the default value (10 minutes) in config is also preserved.
    config.harness.codex.idle_timeout_minutes = 10;
    config.harness.codex.idle_timeout_explicit = true;
    assert_eq!(
        crate::thread::rest_duration(None, &config, finished_thread, &codex, true),
        Some(Duration::from_secs(600))
    );

    // Setting `idle_timeout_minutes = 0` still disables resting altogether.
    config.harness.codex.idle_timeout_minutes = 0;
    assert_eq!(
        crate::thread::rest_duration(None, &config, finished_thread, &codex, true),
        None
    );
    assert_eq!(
        crate::thread::rest_duration(None, &config, coordinator, &codex, false),
        None
    );
}

#[test]
fn live_step_status_derives_clean_secret_safe_lines() {
    use loft_protocol::ToolKind;
    let call = |tool: &str, tool_kind: ToolKind, title: &str, input: serde_json::Value| {
        crate::thread::live_step_status(&ItemBody::ToolCall {
            tool: tool.into(),
            tool_kind,
            title: title.into(),
            input,
            output: None,
            is_error: false,
            images: Vec::new(),
        })
    };
    assert_eq!(
        call(
            "Read",
            ToolKind::FileRead,
            "Read",
            serde_json::json!({"file_path": "/repo/src/ARBITRARY_VALUE_123.rs"}),
        )
        .as_deref(),
        Some("Reading files")
    );
    assert_eq!(
        call(
            "Edit",
            ToolKind::FileChange,
            "Edit",
            serde_json::json!({"TargetFile": r"C:\repo\ARBITRARY_VALUE_123.rs"}),
        )
        .as_deref(),
        Some("Editing files")
    );
    assert_eq!(
        call(
            "Bash",
            ToolKind::Command,
            "curl -H 'Authorization: Bearer secret-token' https://api.example.com",
            serde_json::json!({"command": "curl -H 'Authorization: Bearer secret-token'"}),
        )
        .as_deref(),
        Some("Running a command")
    );
    assert_eq!(
        call(
            "Read",
            ToolKind::FileRead,
            "Read secret",
            serde_json::json!({"file_path": "/repo/.env.production"}),
        )
        .as_deref(),
        Some("Reading files")
    );
    assert_eq!(
        call(
            "Edit",
            ToolKind::FileChange,
            "Edit creds",
            serde_json::json!({"TargetFile": "/repo/credentials.json"}),
        )
        .as_deref(),
        Some("Editing files")
    );
    assert_eq!(
        call(
            "Grep",
            ToolKind::Search,
            "Search for api_key",
            serde_json::json!({"query": "sk_live_123456"}),
        )
        .as_deref(),
        Some("Searching")
    );
    assert_eq!(
        call(
            "Agent",
            ToolKind::Subagent,
            "Inspect private key",
            serde_json::json!({}),
        )
        .as_deref(),
        Some("Working with a helper")
    );
    assert_eq!(
        call(
            "mcp__custom__query",
            ToolKind::Mcp,
            "SELECT secret FROM keys",
            serde_json::json!({"sql": "SELECT secret FROM keys"}),
        )
        .as_deref(),
        Some("Using a tool")
    );
    assert_eq!(
        call(
            "WebFetch",
            ToolKind::WebFetch,
            "Bearer secret",
            serde_json::json!({"url": "https://user:pass@example.com/private?token=1"}),
        )
        .as_deref(),
        Some("Reading a page")
    );
    assert_eq!(
        call(
            "WebFetch",
            ToolKind::WebFetch,
            "secret",
            serde_json::json!({"url": "SYNTHETICVALUE123"}),
        )
        .as_deref(),
        Some("Reading a page")
    );
    assert_eq!(
        call(
            "TodoWrite",
            ToolKind::Todo,
            "Rotate production keys",
            serde_json::json!({"todos": ["secret"]}),
        )
        .as_deref(),
        Some("Updating tasks")
    );
    assert_eq!(
        call(
            "CustomTool",
            ToolKind::Other,
            "SYNTHETICVALUE123",
            serde_json::json!({"arg": "SYNTHETICVALUE123"}),
        )
        .as_deref(),
        Some("Working\u{2026}")
    );
    assert_eq!(
        call(
            "secret",
            ToolKind::Mcp,
            "token",
            serde_json::json!({"value": "hunter2"}),
        )
        .as_deref(),
        Some("Waiting for a secret")
    );
}

#[tokio::test]
async fn a_finished_project_thread_rests_at_45s_and_keeps_unfinished_and_coordinator_warm() {
    use loft_harness::HarnessEvent;
    use loft_protocol::ToolKind;
    let clock = Arc::new(crate::thread::RestClock::new());
    let t0 = clock.now();
    let mut p = Played::new(NEVER, |o| {
        o.idle_timeout = None;
        o.mcp_bridge = Some(crate::McpBridge {
            exe: "/nonexistent/aere-agentsd".into(),
            home: "/nonexistent".into(),
        });
    })
    .await;
    *crate::lock(&p.core.rest_clock) = Some(clock.clone());

    let Response::Thread {
        thread: coordinator,
    } = p
        .core
        .handle(Request::OpenCoordinator {
            project_id: p.thread.project_id.clone(),
            harness: HarnessId(HarnessId::CODEX.into()),
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(
        coordinator.role,
        Some(loft_protocol::ThreadRole::Coordinator)
    );
    assert!(matches!(
        p.thread.role,
        Some(loft_protocol::ThreadRole::Thread { .. })
    ));

    // Coordinator starts and finishes a turn; its deadline is 600s, not 45s.
    p.core
        .handle(Request::SendMessage {
            thread_id: coordinator.id.clone(),
            text: "plan".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    let mut coord_session = p.session().await;
    coord_session.ready("C");
    assert_eq!(coord_session.turn(vec![]).await.text, "plan");
    wait_for(&p.core, &coordinator.id, turn_done).await;
    clock
        .wait_deadline(&coordinator.id, t0 + Duration::from_secs(600))
        .await;

    // Project thread runs tools (verifying live status transitions) and finishes
    // an intermediate turn WITHOUT reporting completion.
    p.send("work").await;
    let mut first = p.session().await;
    let key = first.cfg.env[crate::SESSION_PASS_ENV].clone();
    first.ready("T");
    let loft_harness::SessionCommand::StartTurn(input) = first.command().await else {
        panic!("not a message")
    };
    assert_eq!(input.text, "work");
    first.ends.emit(HarnessEvent::TurnStarted);
    first.ends.emit(HarnessEvent::ItemStarted {
        parent: None,
        native_id: "r1".into(),
        body: ItemBody::ToolCall {
            tool: "Read".into(),
            tool_kind: ToolKind::FileRead,
            title: "Read".into(),
            input: serde_json::json!({"file_path": "/repo/src/a.rs"}),
            output: None,
            is_error: false,
            images: Vec::new(),
        },
    });
    p.until(|t, _| t.doing.as_ref().is_some_and(|d| d.text == "Reading files"))
        .await;

    first.ends.emit(HarnessEvent::ItemStarted {
        parent: None,
        native_id: "c1".into(),
        body: ItemBody::ToolCall {
            tool: "Bash".into(),
            tool_kind: ToolKind::Command,
            title: "Run tests".into(),
            input: serde_json::json!({"command": "cargo test"}),
            output: None,
            is_error: false,
            images: Vec::new(),
        },
    });
    p.until(|t, _| {
        t.doing
            .as_ref()
            .is_some_and(|d| d.text == "Running a command")
    })
    .await;

    first.ends.emit(HarnessEvent::ItemCompleted {
        native_id: "c1".into(),
        body: None,
        tool_result: None,
        status: ItemStatus::Completed,
    });
    p.until(|t, _| t.doing.as_ref().is_some_and(|d| d.text == "Reading files"))
        .await;

    first.ends.emit(HarnessEvent::ItemCompleted {
        native_id: "r1".into(),
        body: None,
        tool_result: None,
        status: ItemStatus::Completed,
    });
    p.until(|t, _| t.doing.is_none()).await;

    // Intermediate turn ends without reporting: live status clears and deadline is 600s.
    first.ends.emit(completed());
    p.until(turn_done).await;
    assert_eq!(p.now().doing, None);
    clock
        .wait_deadline(&p.thread.id, t0 + Duration::from_secs(600))
        .await;

    // Past 45s (54s): neither the unfinished worker nor the coordinator rests.
    clock.advance(Duration::from_secs(54));
    first
        .stays("unfinished project thread keeps 600s timeout")
        .await;
    coord_session.stays("coordinator keeps 600s timeout").await;

    // Accepted completion report during a turn arms the 45s deadline once the turn ends.
    let t1 = clock.now();
    p.send("finish").await;
    let loft_harness::SessionCommand::StartTurn(finish_input) = first.command().await else {
        panic!("not a message")
    };
    assert_eq!(finish_input.text, "finish");
    first.ends.emit(HarnessEvent::TurnStarted);
    let (reply, rx) = tokio::sync::oneshot::channel();
    p.core
        .thread_handle(&p.thread.id)
        .unwrap()
        .send(crate::thread::ThreadCmd::HasReported {
            text: "Done.".into(),
            is_done: true,
            reply,
        })
        .unwrap();
    rx.await.unwrap().unwrap();
    first.stays("its turn is still running").await;
    first.ends.emit(completed());
    p.until(turn_done).await;
    clock
        .wait_deadline(&p.thread.id, t1 + Duration::from_secs(45))
        .await;

    // At 44s: still warm. At 45s: rests and frees its session key; coordinator stays alive.
    clock.advance(Duration::from_secs(44));
    first
        .stays("only 44s elapsed since accepted completion report")
        .await;
    clock.advance(Duration::from_secs(1));
    first.is_ended().await;
    assert!(p.core.agent_with_key(&key).is_none());
    coord_session
        .stays("coordinator stays warm while finished thread rests")
        .await;
    drop(first);

    // Follow-up wakes the rested thread with its saved session id and clears completion state.
    let t2 = clock.now();
    p.send("follow up").await;
    let mut second = p.session().await;
    assert_eq!(second.cfg.resume.as_deref(), Some("T"));
    assert_eq!(second.turn(vec![]).await.text, "follow up");
    p.until(turn_done).await;
    clock
        .wait_deadline(&p.thread.id, t2 + Duration::from_secs(600))
        .await;
    clock.advance(Duration::from_secs(50));
    second
        .stays("resumed turn has not reported completion")
        .await;

    // At 600s from t2, both coordinator and resumed unfinished worker rest normally.
    clock.advance(Duration::from_secs(550));
    coord_session.is_ended().await;
    second.is_ended().await;
}

#[tokio::test]
async fn an_idle_project_thread_gets_a_fresh_45s_grace_period_on_report() {
    let clock = Arc::new(crate::thread::RestClock::new());
    let t0 = clock.now();
    let mut p = Played::new(NEVER, |o| o.idle_timeout = None).await;
    *crate::lock(&p.core.rest_clock) = Some(clock.clone());

    p.send("work").await;
    let mut session = p.session().await;
    session.ready("S");
    assert_eq!(session.turn(vec![]).await.text, "work");
    p.until(turn_done).await;
    clock
        .wait_deadline(&p.thread.id, t0 + Duration::from_secs(600))
        .await;

    // A non-completion report (e.g. `done: false`, `stuck: true`, or held by
    // uncommitted changes) keeps the full 600s idle timeout.
    clock.advance(Duration::from_secs(20));
    let (reply, rx) = tokio::sync::oneshot::channel();
    p.core
        .thread_handle(&p.thread.id)
        .unwrap()
        .send(crate::thread::ThreadCmd::HasReported {
            text: "Still working.".into(),
            is_done: false,
            reply,
        })
        .unwrap();
    rx.await.unwrap().unwrap();
    clock
        .wait_deadline(&p.thread.id, t0 + Duration::from_secs(600))
        .await;

    // Advance 10s more (30s idle total) before the accepted completion report
    // arrives: the thread gets a fresh 45s grace period (t0 + 75s), not t0 + 45s.
    clock.advance(Duration::from_secs(10));
    let (reply, rx) = tokio::sync::oneshot::channel();
    p.core
        .thread_handle(&p.thread.id)
        .unwrap()
        .send(crate::thread::ThreadCmd::HasReported {
            text: "Done.".into(),
            is_done: true,
            reply,
        })
        .unwrap();
    rx.await.unwrap().unwrap();
    clock
        .wait_deadline(&p.thread.id, t0 + Duration::from_secs(75))
        .await;

    clock.advance(Duration::from_secs(44));
    session
        .stays("only 44s elapsed since becoming eligible")
        .await;
    clock.advance(Duration::from_secs(1));
    session.is_ended().await;
}

#[tokio::test]
async fn report_tool_gates_45s_rest_and_reopen_cancels_short_deadline() {
    let clock = Arc::new(crate::thread::RestClock::new());
    let t0 = clock.now();
    let mut p = Played::new(NEVER, |o| o.idle_timeout = None).await;
    *crate::lock(&p.core.rest_clock) = Some(clock.clone());
    // Ensure the project has a coordinator inbox so `report` is accepted cleanly.
    let Response::Thread { .. } = p
        .core
        .handle(Request::OpenCoordinator {
            project_id: p.thread.project_id.clone(),
            harness: HarnessId(HarnessId::CODEX.into()),
        })
        .await
        .unwrap()
    else {
        panic!()
    };

    p.send("work").await;
    let mut session = p.session().await;
    session.ready("R");
    assert_eq!(session.turn(vec![]).await.text, "work");
    p.until(turn_done).await;
    clock
        .wait_deadline(&p.thread.id, t0 + Duration::from_secs(600))
        .await;

    let (_key, agent) = agent_of(&p.core, &p.thread.id);
    // Progress report (`done: false`) keeps the 600s deadline.
    let progress = crate::project_tests::call(
        &p.core,
        &agent,
        "report",
        serde_json::json!({"text": "Halfway done."}),
    )
    .await;
    assert!(!progress.is_error, "{}", progress.text);
    clock
        .wait_deadline(&p.thread.id, t0 + Duration::from_secs(600))
        .await;

    // `done: true` with `stuck: true` is NOT a completion report and keeps 600s.
    let stuck = crate::project_tests::call(
        &p.core,
        &agent,
        "report",
        serde_json::json!({"text": "Blocked.", "done": true, "stuck": true}),
    )
    .await;
    assert!(!stuck.is_error, "{}", stuck.text);
    clock
        .wait_deadline(&p.thread.id, t0 + Duration::from_secs(600))
        .await;

    // Accepted completion report (`done: true`) arms a fresh 45s deadline.
    clock.advance(Duration::from_secs(15));
    let done = crate::project_tests::call(
        &p.core,
        &agent,
        "report",
        serde_json::json!({"text": "Finished.", "done": true}),
    )
    .await;
    assert!(!done.is_error, "{}", done.text);
    clock
        .wait_deadline(&p.thread.id, t0 + Duration::from_secs(60))
        .await;

    // Reopening before the 45s deadline invalidates the short deadline and re-arms 600s.
    clock.advance(Duration::from_secs(20));
    let (reply, rx) = tokio::sync::oneshot::channel();
    p.core
        .thread_handle(&p.thread.id)
        .unwrap()
        .send(crate::thread::ThreadCmd::Resolve {
            resolved: false,
            stop: false,
            by_agent: false,
            step: None,
            reply,
        })
        .unwrap();
    rx.await.unwrap().unwrap();
    clock
        .wait_deadline(&p.thread.id, t0 + Duration::from_secs(635))
        .await;
    clock.advance(Duration::from_secs(60));
    session
        .stays("reopening cancelled the 45s completion deadline")
        .await;
}

/// An agent whose side of each session is the test's.
struct HandedHarness(tokio::sync::mpsc::UnboundedSender<loft_harness::SessionEnds>);

impl Harness for HandedHarness {
    fn id(&self) -> HarnessId {
        HarnessId(HarnessId::FAKE.into())
    }
    fn capabilities(&self) -> loft_harness::Capabilities {
        loft_harness::Capabilities {
            compact: true,
            ..Default::default()
        }
    }
    fn open_session(
        &self,
        _cfg: loft_harness::SessionConfig,
    ) -> anyhow::Result<loft_harness::SessionHandle> {
        let (handle, ends) = loft_harness::SessionHandle::pair();
        let _ = self.0.send(ends);
        Ok(handle)
    }
}

/// A thread in a turn, and the agent's side of it.
pub(crate) async fn handed() -> (Fixture, Thread, loft_harness::SessionEnds) {
    let (f, thread, ends, _) = handed_on().await;
    (f, thread, ends)
}

/// The same, with the sessions that come after.
async fn handed_on() -> (
    Fixture,
    Thread,
    loft_harness::SessionEnds,
    tokio::sync::mpsc::UnboundedReceiver<loft_harness::SessionEnds>,
) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("db.sqlite");
    let (tx, mut sessions) = tokio::sync::mpsc::unbounded_channel();
    let core = Core::new(
        Store::open(&db).unwrap(),
        vec![Arc::new(HandedHarness(tx))],
        CoreOptions::default(),
    );
    let thread = new_thread(&core, dir.path()).await;
    core.handle(Request::SendMessage {
        thread_id: thread.id.clone(),
        text: "go".into(),
        attachments: vec![],
    })
    .await
    .unwrap();
    let ends = sessions.recv().await.unwrap();
    ends.emit(loft_harness::HarnessEvent::TurnStarted);
    let f = Fixture {
        core,
        _dir: dir,
        db,
    };
    (f, thread, ends, sessions)
}

fn asks(name: &str) -> loft_harness::HarnessEvent {
    loft_harness::HarnessEvent::RequestOpened {
        native_id: name.into(),
        kind: loft_protocol::RequestKind::ToolApproval,
        title: name.into(),
        detail: serde_json::json!({ "input": { "command": name } }),
        options: vec![DecisionKind::AllowOnce, DecisionKind::Deny],
        related_item: None,
    }
}

/// The status of each request, by title.
fn asked(core: &Core, id: &ThreadId) -> Vec<(String, RequestStatus)> {
    let mut all: Vec<_> = thread_snapshot(core, id)
        .3
        .into_iter()
        .map(|r| (r.title, r.status))
        .collect();
    all.sort_by(|a, b| a.0.cmp(&b.0));
    all
}

async fn answer(
    core: &Arc<Core>,
    id: &ThreadId,
    title: &str,
    decision: DecisionKind,
) -> CoreResult<Response> {
    let request = thread_snapshot(core, id)
        .3
        .into_iter()
        .find(|r| r.title == title)
        .unwrap();
    core.handle(Request::RespondRequest {
        thread_id: id.clone(),
        request_id: request.id,
        decision,
        reply: None,
    })
    .await
}

/// Codex has no step for its questions: what was answered stays in the chat all the same.
#[tokio::test]
async fn an_answered_question_without_a_step_gets_one() {
    let (f, thread, ends) = handed().await;
    let steps = || {
        let items = thread_snapshot(&f.core, &thread.id).2;
        let is_step = |i: &Item| matches!(&i.body, ItemBody::ToolCall { tool, .. } if tool == "AskUserQuestion");
        items.into_iter().filter(is_step).collect::<Vec<_>>()
    };
    let question = |name: &str| loft_harness::HarnessEvent::RequestOpened {
        native_id: name.into(),
        kind: loft_protocol::RequestKind::Question,
        title: name.into(),
        detail: serde_json::json!({ "questions": [{ "id": "q", "question": "Which?" }] }),
        options: vec![
            DecisionKind::AllowOnce,
            DecisionKind::Deny,
            DecisionKind::DenyAndStop,
        ],
        related_item: None,
    };
    for (count, name, decision) in [
        (1, "a", DecisionKind::AllowOnce),
        (2, "b", DecisionKind::Deny),
        (2, "c", DecisionKind::DenyAndStop),
    ] {
        ends.emit(question(name));
        wait_for(&f.core, &thread.id, |_, _| {
            let all = asked(&f.core, &thread.id);
            all.contains(&(name.to_owned(), RequestStatus::Open))
        })
        .await;
        answer(&f.core, &thread.id, name, decision).await.unwrap();
        let steps = steps();
        assert_eq!(steps.len(), count, "{name}");
        let requests = thread_snapshot(&f.core, &thread.id).3;
        let request = requests.iter().find(|r| r.title == name).unwrap();
        let has_step = steps
            .iter()
            .any(|i| Some(&i.id) == request.item_id.as_ref());
        assert_eq!(has_step, decision != DecisionKind::DenyAndStop, "{name}");
    }
}

#[tokio::test]
async fn an_answer_closes_only_its_own_question() {
    use loft_harness::{HarnessEvent, SessionCommand};
    let (f, thread, mut ends) = handed().await;
    // Whatever the mode, the engine leaves the answer to the person.
    f.core
        .handle(Request::SetPermissionMode {
            thread_id: thread.id.clone(),
            mode: Some(loft_protocol::PermissionMode::FullAccess),
            id: None,
            agent: None,
        })
        .await
        .unwrap();
    for name in ["a", "b", "c"] {
        ends.emit(asks(name));
    }
    wait_for(&f.core, &thread.id, |_, _| {
        asked(&f.core, &thread.id).len() == 3
    })
    .await;
    while let Ok(command) = ends.commands.try_recv() {
        assert!(!matches!(command, SessionCommand::Respond { .. }));
    }
    // Not one of the choices: nothing goes to the agent.
    let refused = answer(&f.core, &thread.id, "b", DecisionKind::AllowSession).await;
    assert!(refused.is_err());
    let mut lasting = asks("e");
    if let HarnessEvent::RequestOpened { options, .. } = &mut lasting {
        *options = vec![DecisionKind::AllowSession, DecisionKind::Deny];
    }
    ends.emit(lasting);
    wait_for(&f.core, &thread.id, |_, _| {
        asked(&f.core, &thread.id).len() == 4
    })
    .await;
    let refused = answer(&f.core, &thread.id, "e", DecisionKind::AllowOnce).await;
    assert!(refused.is_err());
    answer(&f.core, &thread.id, "b", DecisionKind::AllowOnce)
        .await
        .unwrap();
    let sent = tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            if let SessionCommand::Respond {
                native_request_id,
                decision,
                ..
            } = ends.commands.recv().await.unwrap()
            {
                break (native_request_id, decision);
            }
        }
    })
    .await
    .expect("the answer reaches the agent");
    assert_eq!(sent, ("b".to_owned(), DecisionKind::AllowOnce));
    // The agent's side says so too, as every harness does.
    ends.emit(HarnessEvent::RequestResolved {
        native_id: "b".into(),
    });
    ends.emit(asks("d"));
    wait_for(&f.core, &thread.id, |_, _| {
        asked(&f.core, &thread.id).len() == 5
    })
    .await;
    let status = |name: &str| {
        let all = asked(&f.core, &thread.id);
        all.into_iter().find(|(title, _)| title == name).unwrap().1
    };
    assert_eq!(status("b"), RequestStatus::Resolved);
    for name in ["a", "c", "d"] {
        assert_eq!(status(name), RequestStatus::Open, "{name}");
    }
    // The turn ends: all that is still open expires.
    ends.emit(HarnessEvent::TurnCompleted {
        status: TurnStatus::Completed,
        usage: None,
        error: None,
    });
    wait_for(&f.core, &thread.id, turn_done).await;
    for name in ["a", "c", "d"] {
        assert_eq!(status(name), RequestStatus::Expired, "{name}");
        let late = answer(&f.core, &thread.id, name, DecisionKind::AllowOnce).await;
        assert!(late.is_err(), "{name}");
    }
}

#[tokio::test]
async fn a_question_ends_with_the_session_that_asked_it() {
    use loft_harness::HarnessEvent;
    let (f, thread, ends) = handed().await;
    ends.emit(HarnessEvent::TurnCompleted {
        status: TurnStatus::Completed,
        usage: None,
        error: None,
    });
    // From work it left in the background.
    ends.emit(asks("a"));
    wait_for(&f.core, &thread.id, |t, _| {
        t.status == ThreadStatus::WaitingApproval
    })
    .await;
    ends.emit(HarnessEvent::Exited {
        code: Some(0),
        stderr_tail: String::new(),
    });
    wait_for(&f.core, &thread.id, |t, _| t.status == ThreadStatus::Idle).await;
    assert_eq!(
        asked(&f.core, &thread.id),
        [("a".to_owned(), RequestStatus::Expired)]
    );
    let late = answer(&f.core, &thread.id, "a", DecisionKind::AllowOnce).await;
    assert!(late.is_err());
}

#[tokio::test]
async fn shutting_down_waits_once_for_all_threads() {
    let dir = tempfile::tempdir().unwrap();
    let core = Core::new(
        Store::open_in_memory().unwrap(),
        vec![],
        CoreOptions {
            stop_wait: Duration::from_millis(200),
            secrets_dir: dir.path().join("secrets"),
            ..Default::default()
        },
    );
    let mut stuck = Vec::new();
    for _ in 0..200 {
        let (thread, commands) = tokio::sync::mpsc::unbounded_channel();
        lock(&core.threads).insert(ThreadId::new(), thread);
        // Kept, or its answer would come at once: gone.
        stuck.push(commands);
    }
    // One after another they would take 50 seconds.
    tokio::time::timeout(Duration::from_secs(25), core.shutdown())
        .await
        .expect("waited for each");
    for commands in &mut stuck {
        assert!(matches!(
            commands.try_recv(),
            Ok(thread::ThreadCmd::Shutdown { .. })
        ));
    }
}

/// An adapter that doesn't answer keeps nothing running.
#[cfg(unix)]
#[test]
fn an_agent_that_does_not_stop_is_ended() {
    use loft_harness::{HarnessEvent, SessionCommand, SessionConfig, SessionHandle};
    use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};

    struct StuckHarness(u32);

    impl Harness for StuckHarness {
        fn id(&self) -> HarnessId {
            HarnessId("stuck".into())
        }
        fn capabilities(&self) -> loft_harness::Capabilities {
            Default::default()
        }
        fn open_session(&self, _cfg: SessionConfig) -> anyhow::Result<SessionHandle> {
            let (mut handle, mut ends) = SessionHandle::pair();
            handle.pid = Some(self.0);
            tokio::spawn(async move {
                while let Some(cmd) = ends.commands.recv().await {
                    if matches!(cmd, SessionCommand::StartTurn(_)) {
                        ends.emit(HarnessEvent::TurnStarted);
                        ends.emit(HarnessEvent::TurnCompleted {
                            status: TurnStatus::Completed,
                            usage: None,
                            error: None,
                        });
                    }
                }
                std::future::pending::<()>().await;
            });
            Ok(handle)
        }
    }

    let mut agent = std::process::Command::new("sleep")
        .arg("600")
        .process_group(0)
        .spawn()
        .unwrap();
    let pid = agent.id();
    let dir = tempfile::tempdir().unwrap();
    // As in the engine, which exits as soon as `shutdown` returns: what
    // isn't done by then never is.
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let core = Core::new(
            Store::open_in_memory().unwrap(),
            vec![Arc::new(StuckHarness(pid))],
            CoreOptions {
                stop_wait: Duration::from_secs(2),
                secrets_dir: dir.path().join("secrets"),
                ..Default::default()
            },
        );
        let Response::Project { project } = core
            .handle(Request::AddProject {
                path: dir.path().to_string_lossy().into_owned(),
                name: None,
            })
            .await
            .unwrap()
        else {
            panic!()
        };
        let Response::Thread { thread } = core
            .handle(Request::CreateThread {
                project_id: project.id,
                harness: HarnessId("stuck".into()),
                title: None,
            })
            .await
            .unwrap()
        else {
            panic!()
        };
        core.handle(Request::SendMessage {
            thread_id: thread.id.clone(),
            text: "hello".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
        wait_for(&core, &thread.id, turn_done).await;
        core.shutdown().await;
    });
    runtime.shutdown_background();
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    let ended = loop {
        if let Some(status) = agent.try_wait().unwrap() {
            break Some(status);
        }
        if std::time::Instant::now() > deadline {
            agent.kill().unwrap();
            agent.wait().unwrap();
            break None;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let signal = ended.expect("still running").signal();
    assert_eq!(signal, Some(loft_harness::process::SIGKILL));
}

/// What a subagent in the background says of itself: its call `a`, its step
/// `a:1`, and that it is waited for.
pub(crate) fn a_subagent_at_work() -> Vec<loft_harness::HarnessEvent> {
    use loft_harness::HarnessEvent;
    let step = |id: &str, tool: &str, tool_kind, parent: Option<&str>| HarnessEvent::ItemStarted {
        native_id: id.into(),
        body: ItemBody::ToolCall {
            tool: tool.into(),
            tool_kind,
            title: "Look".into(),
            input: serde_json::json!({}),
            output: None,
            is_error: false,
            images: Vec::new(),
        },
        parent: parent.map(str::to_owned),
    };
    vec![
        step("a", "Agent", loft_protocol::ToolKind::Subagent, None),
        HarnessEvent::ToolOutput {
            native_id: "a".into(),
            result: loft_harness::ToolResult {
                output: "Async agent launched".into(),
                ..Default::default()
            },
        },
        step("a:1", "Shell", loft_protocol::ToolKind::Command, Some("a")),
        HarnessEvent::BackgroundTasks(vec!["Look".into()]),
    ]
}

pub(crate) fn asks_about(native: &str, step: Option<&str>) -> loft_harness::HarnessEvent {
    use loft_protocol::{DecisionKind, RequestKind};
    loft_harness::HarnessEvent::RequestOpened {
        native_id: native.into(),
        kind: match step {
            Some(_) => RequestKind::ToolApproval,
            None => RequestKind::Question,
        },
        title: native.into(),
        detail: serde_json::json!({ "questions": [] }),
        options: vec![DecisionKind::AllowOnce, DecisionKind::Deny],
        related_item: step.map(str::to_owned),
    }
}

/// The open requests, by their titles.
fn asked_now(p: &Played) -> Vec<(String, loft_protocol::RequestId)> {
    let requests = p.core.with_store(|s| s.requests(&p.thread.id)).unwrap();
    let open = requests
        .into_iter()
        .filter(|r| r.status == RequestStatus::Open);
    open.map(|r| (r.title, r.id)).collect()
}

fn names(asked: &[(String, loft_protocol::RequestId)]) -> Vec<&str> {
    asked.iter().map(|(name, _)| name.as_str()).collect()
}

#[tokio::test]
async fn what_a_subagent_asked_outlives_the_answer_and_the_next_message() {
    use loft_harness::{HarnessEvent, SessionCommand};
    let mut p = Played::new(NEVER, |_| {}).await;
    p.send("first").await;
    let mut agent = p.session().await;
    agent.ready("S");
    let mut says = a_subagent_at_work();
    says.push(HarnessEvent::ItemStarted {
        native_id: "own".into(),
        body: ItemBody::AssistantMessage {
            text: String::new(),
        },
        parent: None,
    });
    says.extend([
        asks_about("its", Some("a:1")),
        asks_about("which", None),
        asks_about("own", Some("own")),
    ]);
    agent.turn(says).await;
    p.until(|_, turns| turns[0].status == TurnStatus::Completed)
        .await;
    assert_eq!(p.now().status, ThreadStatus::WaitingApproval);
    assert_eq!(names(&asked_now(&p)), ["its", "which"]);
    // An agent that still waits for the other hears no.
    let SessionCommand::Respond {
        native_request_id,
        decision,
        ..
    } = agent.command().await
    else {
        panic!("not an answer")
    };
    let no = loft_protocol::DecisionKind::Deny;
    assert_eq!((&*native_request_id, decision), ("own", no));

    // Still there while the next is answered, and after.
    p.send("second").await;
    let SessionCommand::StartTurn(_) = agent.command().await else {
        panic!("not a message")
    };
    agent.says(vec![HarnessEvent::TurnStarted]);
    p.until(|t, turns| turns.len() == 2 && t.status == ThreadStatus::WaitingApproval)
        .await;
    agent.says(vec![completed()]);
    p.until(|_, turns| turns[1].status == TurnStatus::Completed)
        .await;
    let asked = asked_now(&p);
    assert_eq!(names(&asked), ["its", "which"]);
    for (native, id) in asked {
        let answer = Request::RespondRequest {
            thread_id: p.thread.id.clone(),
            request_id: id,
            decision: loft_protocol::DecisionKind::AllowOnce,
            reply: None,
        };
        p.core.handle(answer).await.unwrap();
        let SessionCommand::Respond {
            native_request_id, ..
        } = agent.command().await
        else {
            panic!("not an answer")
        };
        assert_eq!(native_request_id, native);
    }
    assert!(p.now().is_waiting() && p.now().status == ThreadStatus::Idle);

    // A turn of the agent's own begins with a card open, too.
    agent.says(vec![
        asks_about("again", Some("a:1")),
        HarnessEvent::TurnStarted,
    ]);
    p.until(|_, turns| turns.len() == 3).await;
    assert_eq!(p.now().status, ThreadStatus::WaitingApproval);
    // Stopped, nobody waits for an answer.
    agent.says(vec![HarnessEvent::TurnCompleted {
        status: TurnStatus::Interrupted,
        usage: None,
        error: None,
    }]);
    p.until(|_, turns| turns[2].status == TurnStatus::Interrupted)
        .await;
    assert!(asked_now(&p).is_empty());
}

/// The person writes while a subagent asks, and stops that message before
/// the agent has it: it is still in line, held back by the agent's adapter,
/// or its turn failed. What works on isn't what they stopped.
#[tokio::test]
async fn what_a_subagent_asked_outlives_a_message_the_agent_never_got() {
    use loft_harness::{HarnessEvent, SessionCommand};
    use std::sync::atomic::{AtomicBool, Ordering};
    let no = loft_protocol::DecisionKind::Deny;
    for how in ["in line", "held back", "failed", "begun", "broken"] {
        let is_short = Arc::new(AtomicBool::new(false));
        let memory = is_short.clone();
        let mut p = Played::new(NEVER, move |o| {
            o.turns.is_short_of_memory = Arc::new(move || memory.load(Ordering::SeqCst));
        })
        .await;
        p.send("first").await;
        let mut agent = p.session().await;
        agent.ready("S");
        let mut says = a_subagent_at_work();
        says.push(asks_about("its", Some("a:1")));
        agent.turn(says).await;
        p.until(turn_done).await;
        assert_eq!(names(&asked_now(&p)), ["its"], "{how}");

        let _other = (how == "in line").then(|| p.core.turns.began());
        is_short.store(how == "in line", Ordering::SeqCst);
        p.send("second").await;
        let ends = |status| HarnessEvent::TurnCompleted {
            status,
            usage: None,
            error: None,
        };
        if how == "in line" {
            let thread_id = p.thread.id.clone();
            let stop = Request::Interrupt { thread_id };
            p.core.handle(stop).await.unwrap();
        } else {
            let SessionCommand::StartTurn(_) = agent.command().await else {
                panic!("not a message")
            };
            agent.says(match how {
                "held back" => vec![
                    HarnessEvent::TurnStarted,
                    HarnessEvent::Unsent,
                    ends(TurnStatus::Interrupted),
                ],
                "failed" => vec![ends(TurnStatus::Failed)],
                "broken" => vec![HarnessEvent::TurnStarted, ends(TurnStatus::Failed)],
                _ => vec![HarnessEvent::TurnStarted, ends(TurnStatus::Interrupted)],
            });
        }
        p.until(|_, turns| turns.len() == 2 && turns[1].status.is_terminal())
            .await;
        let asked = asked_now(&p);
        let is_over = ["begun", "broken"].contains(&how);
        if is_over {
            // The stop was meant for all of it, and the agent hears so.
            assert!(asked.is_empty());
        } else {
            assert_eq!(names(&asked), ["its"], "{how}");
            assert_eq!(p.now().status, ThreadStatus::WaitingApproval, "{how}");
            assert!(agent.told_nothing(), "{how}");
            let answer = Request::RespondRequest {
                thread_id: p.thread.id.clone(),
                request_id: asked[0].1.clone(),
                decision: no,
                reply: None,
            };
            p.core.handle(answer).await.unwrap();
        }
        let SessionCommand::Respond {
            native_request_id,
            decision,
            ..
        } = agent.command().await
        else {
            panic!("not an answer")
        };
        assert_eq!((&*native_request_id, decision), ("its", no), "{how}");
        // Its step is still the one it was.
        let (_, _, items, _) = thread_snapshot(&p.core, &p.thread.id);
        let step = items.iter().find(|i| i.parent_id.is_some()).unwrap();
        let works = step.status == ItemStatus::InProgress;
        assert_eq!(works, !is_over, "{how}");
    }
}

#[tokio::test]
async fn a_stop_ends_what_works_on_alone() {
    use loft_harness::{HarnessEvent, SessionCommand};
    for (agent, stops) in [(HarnessId::OPENCODE, true), (HarnessId::CLAUDE, false)] {
        let mut p = Played::new(NEVER, |_| {}).await;
        p.run_with(agent).await;
        p.send("first").await;
        let mut first = p.session().await;
        first.ready("S");
        first.turn(a_subagent_at_work()).await;
        p.until(turn_done).await;
        // A stop meant for the answer, which just ended, comes too late.
        let thread_id = p.thread.id.clone();
        let late = p.core.handle(Request::Interrupt { thread_id }).await;
        assert_eq!(late.unwrap_err().code, ErrorCode::Conflict);
        assert!(p.now().is_waiting());

        let stop = || {
            let thread_id = p.thread.id.clone();
            p.core.handle(Request::StopWork { thread_id })
        };
        stop().await.unwrap();
        if stops {
            // It can end that by itself.
            assert!(matches!(first.command().await, SessionCommand::Interrupt));
            let ends = |id: &str| HarnessEvent::ItemCompleted {
                native_id: id.into(),
                body: None,
                tool_result: None,
                status: ItemStatus::Declined,
            };
            let none = HarnessEvent::BackgroundTasks(vec![]);
            first.says(vec![ends("a:1"), ends("a"), none]);
        } else {
            first.is_ended().await;
        }
        p.until(|t, _| !t.is_waiting()).await;
        let (_, _, items, _) = thread_snapshot(&p.core, &p.thread.id);
        let calls = items
            .iter()
            .filter(|i| matches!(i.body, ItemBody::ToolCall { .. }));
        assert!(calls.clone().count() > 1);
        for call in calls {
            assert_ne!(call.status, ItemStatus::InProgress);
        }
        let is_said = items.iter().any(|item| {
            matches!(&item.body, ItemBody::Notice { text, .. }
                if text == "Stopped in the background: Look")
        });
        assert_eq!(is_said, !stops);
        // Nothing runs any more.
        assert_eq!(stop().await.unwrap_err().code, ErrorCode::Conflict);
        // The conversation goes on, in the same process if that is still there.
        p.send("second").await;
        if stops {
            assert_eq!(first.turn(vec![]).await.text, "second");
        } else {
            drop(first);
            let mut second = p.session().await;
            assert_eq!(second.cfg.resume.as_deref(), Some("S"));
            assert_eq!(second.turn(vec![]).await.text, "second");
        }
    }
}
