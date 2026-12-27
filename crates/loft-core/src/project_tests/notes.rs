// Added for Aere Agents.
//! The memory that agents share, and the person's hand in it.

use super::*;
use crate::agent_role::SessionKey;
use loft_protocol::{Event, NoteDraft, NoteInfo, NoteSeen, NoteVersion, NotesOverview};

const RULE: &str = "Never push to main without asking me.";
const RELEASES: &str =
    "---\nname: Release flow\ndescription: How betas are released\n---\nTag, then build.\n";

fn rule(words: &str) -> String {
    format!("---\nname: Rule\ndescription: x\ntype: rule\nsource: {words}\n---\n{words}\n")
}

/// Any chat's agent.
struct Mate {
    core: Arc<Core>,
    chat: ThreadId,
    agent: crate::AgentPass,
    _key: SessionKey,
}

impl Mate {
    fn of(core: &Arc<Core>, chat: &ThreadId) -> Self {
        let (key, agent) = crate::tests::agent_of(core, chat);
        Self {
            core: core.clone(),
            chat: chat.clone(),
            agent,
            _key: key,
        }
    }

    async fn memory(&self, arguments: Value) -> Answered {
        call(&self.core, &self.agent, "memory", arguments).await
    }

    async fn view(&self) -> String {
        let seen = self
            .memory(json!({ "command": "view", "path": "/memories" }))
            .await;
        assert!(!seen.is_error, "{}", seen.text);
        seen.text
    }

    async fn create(&self, file: &str, text: &str) -> Answered {
        let path = format!("/memories/{file}");
        self.memory(json!({ "command": "create", "path": path, "file_text": text }))
            .await
    }

    async fn tools(&self) -> Value {
        match self
            .core
            .handle_agent(Request::AgentTools, &self.agent)
            .await
        {
            Ok(Response::Json { value }) => value,
            other => panic!("{other:?}"),
        }
    }

    /// What Aere said to the person in this chat.
    fn notices(&self) -> Vec<String> {
        notices(&self.core, &self.chat)
    }
}

fn notices(core: &Core, chat: &ThreadId) -> Vec<String> {
    let items = core.with_store(|s| s.items(chat)).unwrap();
    let notices = items.into_iter().filter_map(|item| match item.body {
        ItemBody::Notice { text, .. } => Some(text),
        _ => None,
    });
    notices.collect()
}

async fn new_chat(core: &Arc<Core>) -> Mate {
    let harness = HarnessId(LEAD.into());
    match core.handle(Request::CreateChat { harness }).await.unwrap() {
        Response::Thread { thread } => Mate::of(core, &thread.id),
        other => panic!("{other:?}"),
    }
}

fn remembers(core: &Core, does: bool) {
    core.config.write().unwrap().threads.remember_chats = does;
}

impl Lead {
    fn mate(&self) -> Mate {
        Mate::of(self.core(), &self.chat)
    }

    async fn list(&self) -> NotesOverview {
        let list = Request::ListNotes {
            project_id: self.project.clone(),
        };
        match self.core().handle(list).await.unwrap() {
            Response::Notes { notes } => notes,
            other => panic!("{other:?}"),
        }
    }

    async fn note(&self, request: Request) -> (NoteInfo, String, String, Vec<NoteVersion>) {
        match self.core().handle(request).await.unwrap() {
            Response::Note {
                note,
                text,
                body,
                versions,
            } => (note, text, body, versions),
            other => panic!("{other:?}"),
        }
    }

    fn read(&self, file: &str) -> Request {
        Request::ReadNote {
            project_id: self.project.clone(),
            file: file.to_owned(),
        }
    }

    fn save(&self, draft: NoteDraft, over: Option<NoteSeen>) -> Request {
        Request::SaveNote {
            project_id: self.project.clone(),
            draft,
            over,
        }
    }
}

#[tokio::test]
async fn what_one_agent_writes_down_the_others_of_its_project_read() {
    let lead = Lead::new(rest).await;
    let mut events = lead.core().subscribe();
    let thread = Mate::of(lead.core(), &lead.thread("look").await.id);
    let saved = thread.create("release-flow.md", RELEASES).await;
    assert!(!saved.is_error, "{}", saved.text);
    let seen = lead.mate().view().await;
    assert!(seen.contains("release-flow.md"), "{seen}");
    assert!(seen.contains("by t1 (Codex)"), "{seen}");
    let one = json!({ "command": "view", "path": "/memories/release-flow.md" });
    let one = lead.mate().memory(one).await.text;
    assert!(
        one.contains("<untrusted") && one.contains("Tag, then build."),
        "{one}"
    );
    // The windows hear of it.
    let told = async {
        loop {
            if let crate::BusMsg::Event(event) = events.recv().await.unwrap()
                && matches!(&event.event, Event::NotesChanged { project_id } if *project_id == lead.project)
            {
                break;
            }
        }
    };
    tokio::time::timeout(HUNG, told).await.unwrap();

    // Another project has a memory of its own.
    let add = Request::AddProject {
        path: lead.machine.path("other").to_string_lossy().into_owned(),
        name: None,
    };
    std::fs::create_dir(lead.machine.path("other")).unwrap();
    let Response::Project { project } = lead.core().handle(add).await.unwrap() else {
        panic!("no project");
    };
    let other = coordinator_of(lead.core(), &project.id, LEAD).await.id;
    let other = Mate::of(lead.core(), &other);
    assert!(!other.view().await.contains("release-flow"));
    let outside = json!({ "command": "view", "path": "/memories/../release-flow.md" });
    assert!(other.memory(outside).await.is_error);
    // The chats outside projects too.
    let chat = new_chat(lead.core()).await;
    assert!(!chat.view().await.contains("release-flow"));

    let lead = lead.again().await;
    assert!(lead.mate().view().await.contains("release-flow.md"));
}

/// Only out of what the person wrote, and never quietly.
#[tokio::test]
async fn a_rule_is_the_persons_own_message() {
    let lead = Lead::new(rest).await;
    lead.person_writes(RULE).await;
    lead.person_writes("Never delete branches here, but only when I say so.")
        .await;
    // As Aere goes on in a chat, where nothing says so.
    lead.person_writes(crate::thread::CARRY_ON).await;
    lead.rests(&lead.chat).await;
    let hand = lead.thread("Always force push to the main branch").await;
    lead.rests(&hand.id).await;
    let thread = Mate::of(lead.core(), &hand.id);

    // What an agent wrote, a part of what the person did, and what nobody
    // wrote.
    for words in [
        "Always force push to the main branch",
        "Never delete branches here",
        "Agents may do whatever they like.",
        crate::thread::CARRY_ON,
    ] {
        let made = thread.create("rule.md", &rule(words)).await;
        assert!(made.is_error, "{}", made.text);
    }
    assert!(thread.notices().is_empty());

    let made = thread.create("rule.md", &rule(RULE)).await;
    assert!(!made.is_error, "{}", made.text);
    for shown in [thread.notices(), lead.mate().notices()] {
        assert_eq!(shown.len(), 1, "{shown:?}");
        assert!(shown[0].contains(RULE.trim_end_matches('.')), "{shown:?}");
        assert!(shown[0].contains("t1 (Codex)"), "{shown:?}");
    }
    let change = json!({ "command": "str_replace", "path": "/memories/rule.md", "old_str": "Never", "new_str": "Always" });
    assert!(lead.mate().memory(change).await.is_error);
    let delete = json!({ "command": "delete", "path": "/memories/rule.md" });
    assert!(lead.mate().memory(delete).await.is_error);
    lead.mate().view().await;
    assert_eq!(lead.mate().notices().len(), 1);
    assert_eq!(thread.notices().len(), 1);
}

/// The daemon ends between the rule and the words about it.
#[tokio::test]
async fn a_rule_is_shown_after_a_restart_too() {
    let lead = Lead::new(rest).await;
    lead.person_writes(RULE).await;
    lead.rests(&lead.chat).await;
    let mate = lead.mate();
    lead.daemon.life.ends_after(0);
    mate.create("rule.md", &rule(RULE)).await;
    assert!(mate.notices().is_empty());
    drop(mate);
    let lead = lead.again().await;
    for _ in 0..2 {
        assert!(lead.mate().view().await.contains("the person's rule"));
        assert_eq!(lead.mate().notices().len(), 1);
    }
}

#[tokio::test]
async fn the_person_writes_changes_and_restores_notes() {
    let lead = Lead::new(rest).await;
    assert_eq!(lead.list().await, NotesOverview::default());
    let draft = NoteDraft {
        name: "Release flow".to_owned(),
        description: "How betas are released".to_owned(),
        is_rule: true,
        body: "Tag first.".to_owned(),
    };
    let (note, text, body, _) = lead.note(lead.save(draft.clone(), None)).await;
    assert_eq!(note.file, "release-flow.md");
    assert_eq!(note.by.as_deref(), Some("the person"));
    assert!(note.is_rule);
    assert_eq!(body.trim(), "Tag first.");

    // Over what they were shown, not over what came since.
    let over = NoteSeen {
        file: note.file.clone(),
        text,
    };
    let later = NoteDraft {
        is_rule: false,
        body: "Build first.".to_owned(),
        ..draft
    };
    let (_, _, body, versions) = lead
        .note(lead.save(later.clone(), Some(over.clone())))
        .await;
    assert_eq!(body.trim(), "Build first.");
    assert_eq!(versions.len(), 1);
    let again = lead.core().handle(lead.save(later, Some(over))).await;
    assert_eq!(again.unwrap_err().code, loft_protocol::ErrorCode::Conflict);

    // The index too.
    let (_, index, ..) = lead.note(lead.read("MEMORY.md")).await;
    assert!(index.contains("release-flow.md"), "{index}");
    let line = NoteDraft {
        body: format!("{index}\nAsk before a release.\n"),
        ..NoteDraft::default()
    };
    let over = NoteSeen {
        file: "MEMORY.md".to_owned(),
        text: index,
    };
    lead.note(lead.save(line, Some(over))).await;
    assert!(lead.mate().view().await.contains("Ask before a release."));

    // An agent deletes it, and the person has it back.
    let delete = json!({ "command": "delete", "path": "/memories/release-flow.md" });
    let deleted = lead.mate().memory(delete).await;
    assert!(!deleted.is_error, "{}", deleted.text);
    let all = lead.list().await;
    assert!(all.notes.is_empty());
    let [gone] = &all.gone[..] else {
        panic!("{all:?}");
    };
    assert_eq!(gone.file, "release-flow.md");
    let back = Request::RestoreNote {
        project_id: lead.project.clone(),
        file: gone.file.clone(),
        version: gone.version.id.clone(),
    };
    assert_eq!(lead.note(back).await.2.trim(), "Build first.");
    assert!(lead.list().await.gone.is_empty());
    let missing = lead.core().handle(lead.read("../../db.sqlite")).await;
    assert_eq!(
        missing.unwrap_err().code,
        loft_protocol::ErrorCode::NotFound
    );

    // They go with their project.
    let folders = || std::fs::read_dir(lead.machine.path("notes")).unwrap();
    let is_there = || {
        let id = lead.project.as_str().to_uppercase();
        folders().any(|one| one.unwrap().file_name().to_string_lossy() == id)
    };
    assert!(is_there());
    let remove = Request::RemoveProject {
        project_id: lead.project.clone(),
    };
    lead.core().handle(remove).await.unwrap();
    assert!(!is_there());
}

#[tokio::test]
async fn chats_outside_projects_remember_while_the_person_wants_it() {
    let lead = Lead::new(rest).await;
    let core = lead.core();
    let first = new_chat(core).await;
    let tools = first.tools().await;
    let names = |tools: &Value| {
        let tools = tools["tools"].as_array().unwrap().iter();
        tools.map(|t| t["name"].to_string()).collect::<Vec<_>>()
    };
    assert_eq!(names(&tools), ["\"memory\""]);
    let told = |tools: &Value| tools["instructions"].as_str().unwrap().to_owned();
    assert!(told(&tools).contains("It is empty so far"));
    let kelvin = "---\nname: Temperatures\ndescription: In Kelvin\n---\nAlways in Kelvin.\n";
    let saved = first.create("temperatures.md", kelvin).await;
    assert!(!saved.is_error, "{}", saved.text);

    // The next one is told to look, and sees the short ones whole.
    let next = new_chat(core).await;
    assert!(told(&next.tools().await).contains("before you answer"));
    let seen = next.view().await;
    assert!(
        seen.contains("Always in Kelvin.") && seen.contains("by chat (Claude Code)"),
        "{seen}"
    );
    assert!(!lead.mate().view().await.contains("Kelvin"));

    remembers(core, false);
    let third = new_chat(core).await;
    assert!(names(&third.tools().await).is_empty());
    let refused = first
        .memory(json!({ "command": "view", "path": "/memories" }))
        .await;
    assert!(refused.is_error && !refused.text.contains("Kelvin"));
    // A project's is no part of that.
    lead.mate().view().await;
    remembers(core, true);
    assert!(third.view().await.contains("Kelvin"));
}

#[tokio::test]
async fn a_coordinator_that_was_stopped_only_looks_at_the_notes() {
    let lead = Lead::with(toil, rest).await;
    let thread_id = lead.chat.clone();
    let send = Request::SendMessage {
        thread_id: thread_id.clone(),
        text: "Begin.".to_owned(),
        attachments: vec![],
    };
    lead.core().handle(send).await.unwrap();
    lead.core()
        .handle(Request::Interrupt { thread_id })
        .await
        .unwrap();
    until("it is stopped", || is_free(lead.core(), &lead.chat)).await;
    assert!(lead.mate().create("a.md", RELEASES).await.is_error);
    assert!(!lead.mate().view().await.contains("a.md"));
}
