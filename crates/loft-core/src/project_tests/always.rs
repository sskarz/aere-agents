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
        let parent = step["parent"].as_str().map(str::to_owned);
        if let Some(parent_id) = &parent {
            me.events.send(HarnessEvent::ItemStarted {
                native_id: parent_id.clone(),
                body: ItemBody::ToolCall {
                    tool: "Agent".into(),
                    tool_kind: ToolKind::Subagent,
                    title: "helper".into(),
                    input: json!({}),
                    output: None,
                    is_error: false,
                    images: Vec::new(),
                },
                parent: None,
            });
        }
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
            parent,
        });
        me.events.send(HarnessEvent::RequestOpened {
            native_id: native_id.clone(),
            kind: match tool_kind {
                ToolKind::FileChange => RequestKind::FileChangeApproval,
                _ => RequestKind::ToolApproval,
            },
            title: format!("{tool}: a step"),
            detail: json!({ "tool": tool, "input": step["input"],
                            "blocked_path": step["blocked_path"] }),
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
        Self::on(Machine::new(rest, asker)).await
    }

    async fn on(machine: Machine) -> Self {
        let lead = Lead::on(machine).await;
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

    /// The person has it do `step`, and is asked: what the card offers for
    /// good. They say no.
    async fn offers(&self, step: &Value) -> Option<Allowed> {
        self.person(step).await;
        let request = self.asked().await;
        let deny = self.press(&request, CardPress::Deny);
        self.core().handle(deny).await.unwrap();
        self.rests().await;
        let offered = request.detail.get(ALLOW_HERE)?;
        Some(serde_json::from_value(offered.clone()).unwrap())
    }

    /// The same, and nobody is asked.
    async fn goes_on(&self, step: &Value) -> bool {
        let before = self.decisions().len();
        self.person(step).await;
        until("it was answered or asks", || {
            self.asks().is_some() || self.decisions().len() > before
        })
        .await;
        self.asks().is_none()
    }

    async fn allows(&self, allowed: Allowed) {
        let (project_id, at) = (self.lead.project.clone(), 0);
        let put = Request::PutBackAllowed {
            project_id,
            allowed,
            at,
        };
        self.core().handle(put).await.unwrap();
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

/// Normal project permissions offer and honor Always allow consistently
/// across coordinator-driven and subagent turns.
#[tokio::test]
async fn coordinator_and_subagent_turns_offer_and_honor_always_allow() {
    let room = Room::new().await;
    // Coordinator-driven turn offers ALLOW_HERE before it is granted.
    let first = json!({ "thread": "t1", "text": format!("{} (1)", ls()) });
    let sent = room.lead.call("message_thread", first).await;
    assert!(!sent.is_error, "{}", sent.text);
    let request = room.asked().await;
    assert!(request.detail.get(ALLOW_HERE).is_some(), "{request:?}");
    let press = room.press(&request, CardPress::AllowHere);
    room.core().handle(press).await.unwrap();
    room.rests().await;

    // Once granted, another coordinator-driven turn auto-approves without asking.
    let before = room.decisions().len();
    let second = json!({ "thread": "t1", "text": format!("{} (2)", ls()) });
    let sent = room.lead.call("message_thread", second).await;
    assert!(!sent.is_error, "{}", sent.text);
    until("coordinator turn goes on", || {
        room.asks().is_some() || room.decisions().len() > before
    })
    .await;
    assert!(room.asks().is_none());
    room.rests().await;

    // Subagent commands with unknown cwd (no `cwd` and no explicit folder) must never
    // offer or match a parent-folder command rule.
    let unknown_cwd_helper = json!({
        "tool": "Bash",
        "kind": "command",
        "input": { "command": "ls" },
        "parent": "subagent-unknown-cwd",
    });
    assert!(!room.goes_on(&unknown_cwd_helper).await);
    let ask = room.asked().await;
    assert!(ask.detail.get(ALLOW_HERE).is_none(), "{ask:?}");
    let deny = room.press(&ask, CardPress::Deny);
    room.core().handle(deny).await.unwrap();
    room.rests().await;

    // Subagent commands with a verified explicit `cwd` offer and match folder-scoped rules.
    let folder = room.core().load_thread(&room.hand).unwrap().cwd;
    let verified_cwd_pwd = json!({
        "tool": "Bash",
        "kind": "command",
        "input": { "command": "pwd", "cwd": folder },
        "parent": "subagent-verified-cwd",
    });
    assert!(room.offers(&verified_cwd_pwd).await.is_some());
    let verified_cwd_ls = json!({
        "tool": "Bash",
        "kind": "command",
        "input": { "command": "ls", "cwd": folder },
        "parent": "subagent-verified-cwd-2",
    });
    assert!(room.goes_on(&verified_cwd_ls).await);
    room.rests().await;

    // Subagent commands that explicitly name their folder also offer ALLOW_HERE.
    if cfg!(unix) {
        let named_folder = json!({
            "tool": "Bash",
            "kind": "command",
            "input": { "command": format!("cd '{folder}' && pwd") },
            "parent": "subagent-named-folder",
        });
        assert!(room.offers(&named_folder).await.is_some());
    }
}

/// Remote clients with terminal access disabled can still persist and approve
/// project-scoped Always Allow via request-scoped `CardPress::AllowHere`, for
/// both child threads and the coordinator's own in-chat permission cards.
#[tokio::test]
async fn remote_allow_here_persists_and_approves_with_terminal_disabled() {
    let room = Room::on(Machine::new(asker, asker)).await;
    let no_terminal = crate::RemotePolicy {
        allow_terminal: false,
        allow_browser: false,
    };

    // 1. Thread permission approved remotely via CardPress::AllowHere with terminal off.
    room.person(&ls()).await;
    let request = room.asked().await;
    assert!(request.detail.get(ALLOW_HERE).is_some());
    let press = room.press(&request, CardPress::AllowHere);
    room.core()
        .handle_remote(press, &no_terminal)
        .await
        .unwrap();
    room.rests().await;
    assert_eq!(room.decisions(), [DecisionKind::AllowOnce]);
    assert!(room.asks().is_none());
    let allowed = room.allowed().await;
    assert!(
        matches!(&allowed[..], [Allowed::Command { command, .. }] if command == "ls"),
        "{allowed:?}"
    );

    // 2. Coordinator's own in-chat permission approved remotely via CardPress::AllowHere
    //    with terminal off (not an inbox card).
    let pwd = json!({ "tool": "Bash", "kind": "command", "input": { "command": "pwd" } });
    room.lead.person_writes(&pwd.to_string()).await;
    let coord_ask = || {
        let (_, _, _, requests) = thread_snapshot(room.core(), &room.lead.chat);
        requests
            .into_iter()
            .find(|r| r.status == RequestStatus::Open)
    };
    until("coordinator asks", || coord_ask().is_some()).await;
    let req = coord_ask().unwrap();
    assert!(req.detail.get(ALLOW_HERE).is_some(), "{req:?}");
    let coord_press = Request::PressCard {
        project_id: room.lead.project.clone(),
        thread_id: room.lead.chat.clone(),
        request_id: req.id.clone(),
        press: CardPress::AllowHere,
    };
    room.core()
        .handle_remote(coord_press, &no_terminal)
        .await
        .unwrap();
    until("coordinator resolved", || coord_ask().is_none()).await;
    let allowed = room.allowed().await;
    assert!(
        allowed
            .iter()
            .any(|a| matches!(a, Allowed::Command { command, .. } if command == "pwd")),
        "{allowed:?}"
    );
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
    // (Codex names where a file goes among the files.)
    let mut moves_out = edit("c.txt");
    moves_out["input"] = json!({ "files": [Path::new(&folder).join("c.txt"),
                                           Path::new(&folder).join("../c.txt")] });
    for step in [
        edit("AGENTS.md"),
        edit("../c.txt"),
        deletes,
        moves,
        moves_out,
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

/// Files that are read or looked through, and notes. Never Aere's own folder.
#[tokio::test]
async fn reading_looking_and_the_memory_are_allowed_each_by_itself() {
    let mut machine = Machine::new(rest, asker);
    let paths = loft_config::Paths::new(machine.path("work/aere"));
    std::fs::create_dir_all(paths.private_dir()).unwrap();
    machine.paths = Some(paths.clone());
    let room = Room::on(machine).await;
    let work = room.lead.machine.path("work");
    let on = |tool: &str, kind: &str, file: &Path| json!({ "tool": tool, "kind": kind, "input": { "path": file } });
    let read = on("Read", "file_read", &work.join("a.txt"));
    let search = on("Grep", "search", &work);
    let memory = json!({ "tool": "mcp__agentloft__memory", "kind": "mcp",
                         "input": { "command": "view", "path": "/notes" } });
    assert_eq!(room.offers(&read).await, Some(Allowed::Read));
    assert_eq!(room.offers(&search).await, Some(Allowed::Search));
    assert_eq!(room.offers(&memory).await, Some(Allowed::Memory));
    let own = paths.private_dir().join("a.txt");
    for step in [
        on("Read", "file_read", &own),
        on("Edit", "file_change", &own),
        // Its own program holds it back there.
        json!({ "tool": "Read", "kind": "file_read", "blocked_path": own,
                "input": { "path": work.join("a.txt") } }),
        json!({ "tool": "Bash", "kind": "command", "blocked_path": "/etc",
                "input": { "command": "ls" } }),
        json!({ "tool": "WebSearch", "kind": "search", "input": { "query": "x" } }),
    ] {
        assert_eq!(room.offers(&step).await, None, "{step}");
    }
    room.allows(Allowed::Read).await;
    assert!(room.goes_on(&read).await);
    room.rests().await;
    assert_eq!(room.offers(&search).await, Some(Allowed::Search));
    // The memory is Aere's own: whose words it works on makes no difference.
    room.allows(Allowed::Memory).await;
    let message = json!({ "thread": "t1", "text": memory.to_string() });
    let before = room.decisions().len();
    let sent = room.lead.call("message_thread", message).await;
    assert!(!sent.is_error, "{}", sent.text);
    until("it goes on", || room.decisions().len() > before).await;
    assert!(room.asks().is_none());
}

/// A thread that may only read does no more because of what others may.
#[tokio::test]
async fn a_thread_that_only_reads_keeps_to_that() {
    let room = Room::new().await;
    let folder = room.core().load_thread(&room.hand).unwrap().cwd;
    let file = Path::new(&folder).join("a.txt");
    let edit = json!({ "tool": "Edit", "kind": "file_change", "input": { "path": file } });
    let read = json!({ "tool": "Read", "kind": "file_read", "input": { "path": file } });
    room.allows(Allowed::Edit).await;
    room.allows(Allowed::Read).await;
    let command = "ls".to_owned();
    room.allows(Allowed::Command { command, folder }).await;
    assert!(room.goes_on(&edit).await);
    room.rests().await;
    room.lead.mode(&room.hand, PermissionMode::ReadOnly).await;
    assert_eq!(room.offers(&edit).await, None);
    assert_eq!(room.offers(&ls()).await, None);
    assert!(room.goes_on(&read).await);
}

/// Once the agent's shell may have left the thread's folder, what would run
/// where it stands is asked about for the rest of the chat.
#[tokio::test]
async fn a_command_is_allowed_where_the_shell_still_is() {
    let room = Room::new().await;
    let folder = room.core().load_thread(&room.hand).unwrap().cwd;
    let run = |command: &str| json!({ "tool": "Bash", "kind": "command", "input": { "command": command } });
    let allowed = |command: &str| Allowed::Command {
        command: command.into(),
        folder: folder.clone(),
    };
    room.allows(allowed("ls")).await;
    assert!(room.goes_on(&ls()).await);
    room.rests().await;
    // What leaves it itself would be asked about again.
    let make = run("make && cd vendor");
    room.person(&make).await;
    let request = room.asked().await;
    assert!(request.detail.get(ALLOW_HERE).is_none());
    assert!(request.detail.get(NOT_HERE).is_none());
    // Denied or not, it isn't known where it stands.
    let deny = room.press(&request, CardPress::Deny);
    room.core().handle(deny).await.unwrap();
    room.rests().await;
    assert_eq!(room.offers(&ls()).await, None);
    let mut here = ls();
    here["input"]["cwd"] = json!(folder);
    assert!(room.goes_on(&here).await, "it says where it runs");
    room.rests().await;
    if cfg!(unix) {
        let there = format!("cd '{folder}' && make");
        assert_eq!(room.offers(&run(&there)).await, Some(allowed(&there)));
        assert_eq!(room.offers(&ls()).await, None, "that brings nothing back");
        room.allows(allowed(&there)).await;
        assert!(room.goes_on(&run(&there)).await);
    }
}

/// A long chat is read once, not at each question.
#[tokio::test]
async fn the_chat_is_read_once_for_where_the_shell_is() {
    let room = Room::new().await;
    let offered = room.offers(&ls()).await;
    assert!(offered.is_some());
    let step = |command: &str| {
        let items = room.core().with_store(|s| s.items(&room.hand)).unwrap();
        let is_step = |item: &loft_protocol::Item| matches!(item.body, ItemBody::ToolCall { .. });
        let mut item = items.into_iter().rfind(is_step).unwrap();
        item.id = loft_protocol::ItemId::new();
        item.ordinal += 1_000;
        if let ItemBody::ToolCall { input, .. } = &mut item.body {
            *input = json!({ "command": command });
        }
        vec![loft_protocol::Event::ItemUpserted { item }]
    };
    let forget = || crate::lock(&room.core().shell_places).clear();
    // Written behind its back: only a new look at the chat finds it.
    let unseen = step("cd vendor");
    room.core().with_store(|s| s.commit(unseen)).unwrap();
    assert_eq!(room.offers(&ls()).await, offered);
    // As after a start of the engine.
    forget();
    assert_eq!(room.offers(&ls()).await, None);
}

/// That the shell left is kept with the chat: also when the step was seen
/// before anything was asked, and calls itself something else in the end.
#[tokio::test]
async fn that_a_shell_left_outlives_the_engine() {
    let room = Room::new().await;
    let edit = json!({ "tool": "Edit", "kind": "file_change", "input": { "file_path": "/x" } });
    room.offers(&edit).await;
    let items = room.core().with_store(|s| s.items(&room.hand)).unwrap();
    let is_step = |item: &loft_protocol::Item| matches!(item.body, ItemBody::ToolCall { .. });
    let mut item = items.into_iter().rfind(is_step).unwrap();
    item.id = loft_protocol::ItemId::new();
    item.ordinal += 1_000;
    let mut say = |kind: ToolKind, command: &str, status| {
        if let ItemBody::ToolCall {
            tool_kind, input, ..
        } = &mut item.body
        {
            (*tool_kind, *input) = (kind, json!({ "command": command }));
        }
        item.status = status;
        let event = loft_protocol::Event::ItemUpserted { item: item.clone() };
        room.core().commit(vec![event]).unwrap();
    };
    let left = || {
        let kept = room.core().with_store(|s| s.has_shell_left(&room.hand));
        kept.unwrap()
    };
    // One look that fails isn't the last.
    crate::lock(&room.core().shell_places).clear();
    room.lead.daemon.life.refuses_a_look();
    say(ToolKind::Command, "ls", ItemStatus::InProgress);
    assert!(crate::lock(&room.core().shell_places).is_empty());
    say(ToolKind::Command, "cd vendor", ItemStatus::InProgress);
    assert!(!left(), "it hasn't ended");
    say(ToolKind::FileRead, "", ItemStatus::Completed);
    assert!(left());
    crate::lock(&room.core().shell_places).clear();
    assert_eq!(room.offers(&ls()).await, None);
}

/// What an agent asks for beside the command isn't covered (Codex: more
/// permissions, a connection, words for a command that runs).
#[tokio::test]
async fn a_command_with_more_is_allowed_once() {
    let room = Room::new().await;
    let folder = room.core().load_thread(&room.hand).unwrap().cwd;
    let shell = |more: Option<(&str, Value)>| {
        let mut input = json!({ "command": "ls", "cwd": folder });
        if let Some((name, what)) = more {
            input[name] = what;
        }
        json!({ "tool": "Shell", "kind": "command", "input": input })
    };
    assert!(room.offers(&shell(None)).await.is_some());
    for more in [
        ("additionalPermissions", json!({ "network": null })),
        ("networkApprovalContext", json!({ "host": "a.example" })),
        ("kind", json!("writeStdin")),
    ] {
        assert_eq!(
            room.offers(&shell(Some(more.clone()))).await,
            None,
            "{more:?}"
        );
    }
}

/// What one project's agents may, another's still ask for; coordinators and
/// threads share standing rules equally within their project.
#[tokio::test]
async fn it_holds_for_the_threads_of_that_project() {
    let room = Room::on(Machine::new(asker, asker)).await;
    let folder = room.core().load_thread(&room.lead.chat).unwrap().cwd;
    let command = "ls".to_owned();
    room.allows(Allowed::Command {
        command: command.clone(),
        folder: folder.clone(),
    })
    .await;
    let before = room.decisions().len();
    room.lead.person_writes(&ls().to_string()).await;
    let requests = || {
        let (_, _, _, requests) = thread_snapshot(room.core(), &room.lead.chat);
        requests
            .into_iter()
            .find(|r| r.status == RequestStatus::Open)
    };
    until("the coordinator is answered or asks", || {
        requests().is_some() || room.decisions().len() > before
    })
    .await;
    assert!(requests().is_none());

    let other = ProjectId("another".into());
    assert_eq!(room.core().allowed_in(&room.lead.project).len(), 1);
    assert!(room.core().allowed_in(&other).is_empty());
}

/// A yes is to what the card offered, not to what it has become since.
#[cfg(unix)]
#[tokio::test]
async fn what_changed_under_the_card_isnt_allowed() {
    let room = Room::new().await;
    let machine = &room.lead.machine;
    let inside = machine.path("work/src");
    std::fs::create_dir(&inside).unwrap();
    let edit = json!({ "tool": "Edit", "kind": "file_change",
                       "input": { "file_path": inside.join("a.txt") } });
    room.person(&edit).await;
    let request = room.asked().await;
    assert!(request.detail.get(ALLOW_HERE).is_some());
    std::fs::remove_dir(&inside).unwrap();
    std::os::unix::fs::symlink(machine.path("home"), &inside).unwrap();
    let press = room.press(&request, CardPress::AllowHere);
    assert!(room.core().handle(press).await.is_err());
    assert!(room.allowed().await.is_empty());
}

/// One that can't be written down isn't given, and the person is told.
#[tokio::test]
async fn a_yes_that_cant_be_kept_isnt_one() {
    let mut machine = Machine::new(rest, asker);
    let paths = loft_config::Paths::new(machine.path("aere"));
    // A folder stands where the file goes.
    let file = paths.private_dir().join("allowed-in-projects.json");
    std::fs::create_dir_all(file.join("in the way")).unwrap();
    machine.paths = Some(paths);
    let room = Room::on(machine).await;
    let project = room.lead.project.clone();
    let kept = room.core().allow_here(&project, Allowed::Read, None);
    assert!(kept.is_err());
    assert!(room.allowed().await.is_empty());
}

/// It is written down, and goes with its project.
#[tokio::test]
async fn it_outlives_the_engine_and_not_the_project() {
    let mut machine = Machine::new(rest, rest);
    let paths = loft_config::Paths::new(machine.path("home"));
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

/// A yes covers every folder of the project that the thread works right in,
/// and none beside them.
#[tokio::test]
async fn a_yes_covers_the_projects_further_folders() {
    let mut room = Room::new().await;
    let machine = &room.lead.machine;
    let (work, more) = (machine.path("work"), machine.path("more"));
    std::fs::create_dir_all(&more).unwrap();
    let edit = |file: &Path| json!({ "tool": "Edit", "kind": "file_change", "input": { "path": file.join("a.txt") } });
    let (in_more, beside) = (edit(&more), edit(&machine.path("other")));
    assert_eq!(room.offers(&in_more).await, None, "it isn't the project's");
    let folder = |at: &Path| loft_protocol::PickedFolder {
        path: at.to_string_lossy().into_owned(),
        own_copy: Some(false),
    };
    let set = Request::EditProject {
        project_id: room.lead.project.clone(),
        name: None,
        folders: Some(vec![folder(&work), folder(&more)]),
        over: None,
        icon: None,
    };
    room.core().handle(set).await.unwrap();
    let started = room.lead.start("Look again").await;
    assert!(!started.is_error, "{}", started.text);
    room.hand = newest_thread(room.core(), &room.lead.project).id;
    room.rests().await;
    assert_eq!(room.offers(&in_more).await, Some(Allowed::Edit));
    assert_eq!(room.offers(&beside).await, None);
}

/// Nor what the person gave one chat, until they give it to the project.
#[tokio::test]
async fn a_yes_doesnt_reach_a_folder_added_to_one_chat() {
    let room = Room::new().await;
    let more = room.lead.machine.path("more");
    std::fs::create_dir_all(&more).unwrap();
    // As the app has it once it is picked. (On a Mac the temporary folder is behind a link.)
    let more = loft_config::canonicalize(more).unwrap();
    let more = more.to_string_lossy().into_owned();
    let step = |tool: &str, kind: &str, input: Value| json!({ "tool": tool, "kind": kind, "input": input });
    let file = Path::new(&more).join("a.txt");
    let edit = step("Edit", "file_change", json!({ "path": file }));
    let make = step(
        "Bash",
        "command",
        json!({ "command": "make", "cwd": more.clone() }),
    );
    let change = |change| Request::ChangeChatFolders {
        thread_id: room.hand.clone(),
        change,
    };
    let add = loft_protocol::ChatFolderChange::Add {
        path: more.clone(),
        own_copy: None,
    };
    room.core().handle(change(add)).await.unwrap();
    assert_eq!(room.offers(&edit).await, None);
    assert_eq!(room.offers(&make).await, None);
    // Claude Code says it like this.
    let command = format!("cd {more} && make");
    let goes_there = step("Bash", "command", json!({ "command": command }));
    assert_eq!(room.offers(&goes_there).await, None);
    // Nor does one that is there already.
    room.allows(Allowed::Edit).await;
    let make_there = Allowed::Command {
        command: "make".into(),
        folder: more.clone(),
    };
    room.allows(make_there.clone()).await;
    assert!(!room.goes_on(&edit).await);
    let deny = room.press(&room.asked().await, CardPress::Deny);
    room.core().handle(deny).await.unwrap();
    room.rests().await;
    assert_eq!(room.offers(&make).await, None);

    let give = loft_protocol::ChatFolderChange::ToProject { path: more };
    room.core().handle(change(give)).await.unwrap();
    assert!(room.goes_on(&edit).await);
    room.rests().await;
    assert!(room.goes_on(&make).await);
}

/// Security regression test for PR 34 review findings 1, 3, and 8:
/// - ReadOnly mode allows read-only project tools under `Allowed::ProjectTools`
///   but never mutating or spawning tools.
/// - `blocked_path` blocks both `Allowed::Memory` and `Allowed::ProjectTools`.
/// - Coordinator may auto-approve safe `ProjectTools` after a thread note once
///   granted, except `pass_on` forwarding which still requires the person's
///   own latest message.
#[tokio::test]
async fn project_tools_respect_read_only_blocked_path_and_pass_on() {
    let room = Room::on(Machine::new(asker, asker)).await;
    room.allows(Allowed::ProjectTools).await;
    room.allows(Allowed::Memory).await;

    let read_threads = json!({
        "tool": "mcp__agentloft__list_threads",
        "kind": "mcp",
        "input": {}
    });
    let spawn = json!({
        "tool": "mcp__agentloft__start_thread",
        "kind": "mcp",
        "input": { "task": "edit files" }
    });
    let pass_on_call = json!({
        "tool": "mcp__agentloft__start_thread",
        "kind": "mcp",
        "input": { "task": "edit files", "pass_on": "latest" }
    });
    let blocked_memory = json!({
        "tool": "mcp__agentloft__memory",
        "kind": "mcp",
        "blocked_path": "/private",
        "input": { "command": "view", "path": "/notes" }
    });
    let blocked_project = json!({
        "tool": "mcp__agentloft__list_threads",
        "kind": "mcp",
        "blocked_path": "/private",
        "input": {}
    });

    // blocked_path blocks both Memory and ProjectTools.
    assert_eq!(room.offers(&blocked_memory).await, None);
    assert_eq!(room.offers(&blocked_project).await, None);

    // ReadOnly mode permits read-only project tools but never mutating/spawning tools.
    room.lead.mode(&room.hand, PermissionMode::ReadOnly).await;
    assert!(room.goes_on(&read_threads).await);
    room.rests().await;
    assert!(!room.goes_on(&spawn).await);
    let ask = room.asked().await;
    assert!(ask.detail.get(ALLOW_HERE).is_none());
    let deny = room.press(&ask, CardPress::Deny);
    room.core().handle(deny).await.unwrap();
    room.rests().await;

    // Outside ReadOnly, `pass_on` after an agent message still asks.
    room.lead.mode(&room.hand, PermissionMode::AskAll).await;
    let msg = json!({ "thread": "t1", "text": pass_on_call.to_string() });
    let before = room.decisions().len();
    let sent = room.lead.call("message_thread", msg).await;
    assert!(!sent.is_error, "{}", sent.text);
    until("it asks or answers", || {
        room.asks().is_some() || room.decisions().len() > before
    })
    .await;
    assert!(room.asks().is_some());
    let deny = room.press(&room.asked().await, CardPress::Deny);
    room.core().handle(deny).await.unwrap();
    room.rests().await;

    // Coordinator can auto-approve safe read-only `ProjectTools` once granted.
    let before_coord = room.decisions().len();
    room.lead.person_writes(&read_threads.to_string()).await;
    let coord_asks = || {
        let (_, _, _, requests) = thread_snapshot(room.core(), &room.lead.chat);
        requests
            .into_iter()
            .find(|r| r.status == RequestStatus::Open)
    };
    until("coordinator answers or asks", || {
        coord_asks().is_some() || room.decisions().len() > before_coord
    })
    .await;
    assert!(coord_asks().is_none());
}
