// Added for Aere Agents.
//! "Always allow in this project", with a thread whose agent asks.

use super::*;
use loft_protocol::{ALLOW_HERE, Allowed, NOT_HERE, RequestKind, RequestStatus, RuntimeRequest};

/// Does what the message says in JSON, once the person allowed it.
fn asker(me: &Working, message: String) -> Doing<'_> {
    Box::pin(async move {
        let (Some(from), Some(to)) = (message.find('{'), message.rfind('}')) else {
            return "Done.".to_owned();
        };
        let step: Value = serde_json::from_str(&message[from..=to]).unwrap();
        let tool = step["tool"].as_str().unwrap().to_owned();
        let tool_kind: ToolKind = serde_json::from_value(step["kind"].clone()).unwrap();
        let native_id = format!("step {}", crate::lock(&me.log).decided.len() + 1);
        me.events.send(HarnessEvent::ItemStarted {
            native_id: native_id.clone(),
            body: ItemBody::ToolCall {
                tool: tool.clone(),
                tool_kind,
                title: "a step".into(),
                input: step["input"].clone(),
                output: None,
                is_error: false,
                images: Vec::new(),
            },
            parent: None,
        });
        me.events.send(HarnessEvent::RequestOpened {
            native_id: native_id.clone(),
            kind: match tool_kind {
                ToolKind::FileChange => RequestKind::FileChangeApproval,
                _ => RequestKind::ToolApproval,
            },
            title: format!("{tool}: a step"),
            detail: json!({ "tool": tool, "input": step["input"] }),
            options: vec![
                DecisionKind::AllowOnce,
                DecisionKind::AllowSession,
                DecisionKind::Deny,
            ],
            related_item: Some(native_id.clone()),
        });
        let log = me.log.clone();
        until("an answer", || {
            crate::lock(&log).decided.contains_key(&native_id)
        })
        .await;
        me.events.send(HarnessEvent::ItemCompleted {
            native_id,
            body: None,
            tool_result: None,
            status: ItemStatus::Completed,
        });
        "Done.".to_owned()
    })
}

struct Room {
    lead: Lead,
    hand: ThreadId,
}

impl Room {
    async fn new() -> Self {
        let lead = Lead::new(asker).await;
        // Cards are written once there is a chat for them.
        lead.person_writes("Begin.").await;
        let started = lead.start("Look").await;
        assert!(!started.is_error, "{}", started.text);
        let hand = lead.threads().remove(0).id;
        let room = Self { lead, hand };
        room.rests().await;
        room
    }

    fn core(&self) -> &Arc<Core> {
        &self.lead.daemon.core
    }

    async fn rests(&self) {
        until("the thread rests", || is_free(self.core(), &self.hand)).await;
    }

    /// The person has the thread do `step`.
    async fn person(&self, step: &Value) {
        // (`write` sends the same words once.)
        let nth = self.core().with_store(|s| s.turns(&self.hand)).unwrap();
        let words = format!("{step} ({})", nth.len());
        self.lead.daemon.write(&self.hand, &words).await;
    }

    fn asks(&self) -> Option<RuntimeRequest> {
        let (_, _, _, requests) = thread_snapshot(self.core(), &self.hand);
        let mut requests = requests.into_iter();
        requests.find(|r| r.status == RequestStatus::Open)
    }

    async fn asked(&self) -> RuntimeRequest {
        until("the thread asks", || self.asks().is_some()).await;
        self.asks().unwrap()
    }

    fn press(&self, request: &RuntimeRequest, press: CardPress) -> Request {
        Request::PressCard {
            project_id: self.lead.project.clone(),
            thread_id: self.hand.clone(),
            request_id: request.id.clone(),
            press,
        }
    }

    async fn allowed(&self) -> Vec<Allowed> {
        let project_id = self.lead.project.clone();
        let list = self.core().handle(Request::ListAllowed { project_id });
        match list.await {
            Ok(Response::Allowed { allowed }) => allowed,
            other => panic!("{other:?}"),
        }
    }

    /// What its agent heard, step by step.
    fn decisions(&self) -> Vec<DecisionKind> {
        let log = crate::lock(&self.lead.machine.log);
        let mut all: Vec<_> = log.decided.iter().collect();
        all.sort_by_key(|(name, _)| (name.len(), *name));
        all.into_iter().map(|(_, decision)| *decision).collect()
    }

    fn notices(&self) -> Vec<String> {
        let items = self.core().with_store(|s| s.items(&self.hand)).unwrap();
        let notices = items.into_iter().filter_map(|i| match i.body {
            ItemBody::Notice { text, .. } => Some(text),
            _ => None,
        });
        notices.collect()
    }
}

fn ls() -> Value {
    json!({ "tool": "Bash", "kind": "command", "input": { "command": "ls" } })
}

/// The one who asks once and is told "always" isn't asked again, until the
/// person takes it back. Its agent only ever hears a yes for once.
#[tokio::test]
async fn what_is_always_allowed_isnt_asked_again() {
    let room = Room::new().await;
    room.person(&ls()).await;
    let request = room.asked().await;
    // Not from a phone.
    let press = room.press(&request, CardPress::AllowHere);
    let received = room.lead.machine.path("received");
    let from_afar = room.core().handle_device(press.clone(), &received);
    assert!(from_afar.await.is_err());
    assert!(room.allowed().await.is_empty());

    room.core().handle(press.clone()).await.unwrap();
    room.rests().await;
    assert_eq!(room.decisions(), [DecisionKind::AllowOnce]);
    let what = room.allowed().await;
    assert!(
        matches!(&what[..], [Allowed::Command { command, .. }] if command == "ls"),
        "{what:?}"
    );
    let cards = room.lead.cards();
    let is_said = |card: &String| card.contains("Always allowed in this project");
    assert!(cards.iter().any(is_said), "{cards:?}");
    // Once is enough.
    assert!(room.core().handle(press).await.is_err());

    room.person(&ls()).await;
    until("it goes on", || room.decisions().len() == 2).await;
    room.rests().await;
    assert!(room.asks().is_none());
    assert_eq!(room.decisions(), [DecisionKind::AllowOnce; 2]);
    let notices = room.notices();
    let said = "Allowed without asking (you said this project\u{2019}s threads may: Run `ls` in ";
    assert!(notices.last().unwrap().starts_with(said), "{notices:?}");

    // Another command isn't that one.
    let mut other = ls();
    other["input"]["command"] = json!("ls ");
    room.person(&other).await;
    let request = room.asked().await;
    let deny = room.press(&request, CardPress::Deny);
    room.core().handle(deny).await.unwrap();
    room.rests().await;

    let back = Request::TakeBackAllowed {
        project_id: room.lead.project.clone(),
        allowed: what[0].clone(),
    };
    room.core().handle(back).await.unwrap();
    assert!(room.allowed().await.is_empty());
    room.person(&ls()).await;
    room.asked().await;
}

/// Another agent's words don't make the thread the person's.
#[tokio::test]
async fn it_holds_for_the_persons_own_words() {
    let room = Room::new().await;
    room.person(&ls()).await;
    let request = room.asked().await;
    let press = room.press(&request, CardPress::AllowHere);
    room.core().handle(press).await.unwrap();
    room.rests().await;
    let message = json!({ "thread": "t1", "text": ls().to_string() });
    let sent = room.lead.call("message_thread", message).await;
    assert!(!sent.is_error, "{}", sent.text);
    let request = room.asked().await;
    let why = request.detail[NOT_HERE].as_str().unwrap();
    assert!(why.contains("from the coordinator"), "{why}");
    assert!(request.detail.get(ALLOW_HERE).is_none());
    let press = room.press(&request, CardPress::AllowHere);
    assert!(room.core().handle(press).await.is_err());
}

/// All changes to the project's files are allowed at once, so the card may
/// offer that without this one's words. This one alone is read in the thread.
#[tokio::test]
async fn changes_are_allowed_for_the_projects_files() {
    let room = Room::new().await;
    let folder = room.core().load_thread(&room.hand).unwrap().cwd;
    let edit = |file: &str| {
        let file = Path::new(&folder).join(file);
        json!({ "tool": "Edit", "kind": "file_change",
                "input": { "file_path": file, "new_string": "x" } })
    };
    room.person(&edit("a.txt")).await;
    let request = room.asked().await;
    let once = room.press(&request, CardPress::AllowOnce);
    assert!(room.core().handle(once).await.is_err());
    let press = room.press(&request, CardPress::AllowHere);
    room.core().handle(press).await.unwrap();
    room.rests().await;
    assert_eq!(room.allowed().await, [Allowed::Edit]);
    room.person(&edit("b.txt")).await;
    until("it goes on", || room.decisions().len() == 2).await;
    room.rests().await;
    assert_eq!(room.decisions(), [DecisionKind::AllowOnce; 2]);
    // What an agent is told by is asked about each time, and so is what a
    // step of another kind calls itself.
    let mut deletes = edit("c.txt");
    deletes["tool"] = json!("Delete");
    let mut pretends = edit("c.txt");
    pretends["kind"] = json!("other");
    let mut moves = edit("c.txt");
    moves["input"]["removes"] = json!(["c.txt"]);
    for step in [
        edit("AGENTS.md"),
        edit("../c.txt"),
        deletes,
        moves,
        pretends,
    ] {
        room.person(&step).await;
        let request = room.asked().await;
        assert!(request.detail.get(ALLOW_HERE).is_none(), "{step}");
        let deny = room.press(&request, CardPress::Deny);
        room.core().handle(deny).await.unwrap();
        room.rests().await;
    }
}

/// It is written down, and goes with its project.
#[tokio::test]
async fn it_outlives_the_engine_and_not_the_project() {
    let mut machine = Machine::new(rest, rest);
    let paths = loft_config::Paths::new(&machine.path("home"));
    std::fs::create_dir_all(paths.private_dir()).unwrap();
    machine.paths = Some(paths.clone());
    let lead = Lead::on(machine).await;
    let core = &lead.daemon.core;
    let project_id = lead.project.clone();
    let put = |allowed, at| Request::PutBackAllowed {
        project_id: project_id.clone(),
        allowed,
        at,
    };
    core.handle(put(Allowed::Read, 0)).await.unwrap();
    core.handle(put(Allowed::Edit, 0)).await.unwrap();
    core.handle(put(Allowed::Edit, 9)).await.unwrap();
    let nowhere = Allowed::Command {
        command: "ls".into(),
        folder: "src".into(),
    };
    assert!(core.handle(put(nowhere, 0)).await.is_err());
    let file = paths.private_dir().join("allowed-in-projects.json");
    let read = || {
        let mut saved = crate::allowed_here::AllowedHere::default();
        saved.read(&file, &project_id)
    };
    assert_eq!(read(), [Allowed::Edit, Allowed::Read]);
    let remove = Request::RemoveProject {
        project_id: project_id.clone(),
    };
    core.handle(remove).await.unwrap();
    assert!(read().is_empty());
    // Nothing is allowed in a project that is gone.
    assert!(core.handle(put(Allowed::Read, 0)).await.is_err());
}
