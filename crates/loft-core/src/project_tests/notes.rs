// Added for Aere Agents.
//! The memory that agents share, and the person's hand in it.

use super::*;
use crate::agent_role::SessionKey;
use crate::{BusMsg, CoreResult};
use loft_protocol::{
    DecisionKind, ErrorCode, Event, NoteDraft, NoteInfo, NoteSeen, NoteVersion, NotesOverview,
    RequestId, RequestStatus,
};

const RULE: &str = "Never push to main without asking me.";
/// What Aere calls its file.
const RULE_FILE: &str = "never-push-to-main-without-asking-me.md";
const RELEASES: &str =
    "---\nname: Release flow\ndescription: How betas are released\n---\nTag, then build.\n";

fn rule(words: &str) -> String {
    format!("---\nname: Rule\ndescription: x\ntype: rule\nsource: {words}\n---\n{words}\n")
}

/// Any chat's agent.
pub(super) struct Mate {
    pub(super) core: Arc<Core>,
    pub(super) chat: ThreadId,
    pub(super) agent: crate::AgentPass,
    _key: SessionKey,
}

impl Mate {
    pub(super) fn of(core: &Arc<Core>, chat: &ThreadId) -> Self {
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

    pub(super) async fn tools(&self) -> Value {
        match self
            .core
            .handle_agent(Request::AgentTools, &self.agent)
            .await
        {
            Ok(Response::Json { value }) => value,
            other => panic!("{other:?}"),
        }
    }

    /// The person's answer to the rule that this agent wants to make, and what
    /// the card said.
    async fn makes(&self, file: &str, text: &str, answer: DecisionKind) -> (Answered, String) {
        let person = async {
            until("the person is asked", || self.card().is_some()).await;
            let (id, card) = self.card().unwrap();
            let press = Request::RespondRequest {
                thread_id: self.chat.clone(),
                request_id: id,
                decision: answer,
                reply: None,
            };
            self.core.handle(press).await.unwrap();
            card
        };
        tokio::join!(self.create(file, text), person)
    }

    fn card(&self) -> Option<(RequestId, String)> {
        let (_, _, _, requests) = thread_snapshot(&self.core, &self.chat);
        let open = |r: &&loft_protocol::RuntimeRequest| r.status == RequestStatus::Open;
        let card = requests.iter().rfind(open)?;
        Some((card.id.clone(), format!("{} {}", card.title, card.detail)))
    }

    /// How often it was asked anything.
    fn cards(&self) -> usize {
        thread_snapshot(&self.core, &self.chat).3.len()
    }
}

pub(super) async fn new_chat(core: &Arc<Core>) -> Mate {
    let harness = HarnessId(LEAD.into());
    match core
        .handle(Request::CreateChat {
            harness,
            folder: None,
            own_copy: false,
        })
        .await
        .unwrap()
    {
        Response::Thread { thread } => Mate::of(core, &thread.id),
        other => panic!("{other:?}"),
    }
}

fn remembers(core: &Core, does: bool) {
    core.config.write().unwrap().threads.remember_chats = does;
}

impl Lead {
    pub(super) fn mate(&self) -> Mate {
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

    fn delete(&self, file: &str) -> Request {
        Request::DeleteNote {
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

/// Only out of what the person wrote, and once they said yes to it.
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
    // An ordinary note that speaks of rules is one.
    let ordinary = RELEASES.replace("Tag", "As a rule, tag");
    assert!(!thread.create("flow.md", &ordinary).await.is_error);
    // The person wasn't bothered with any of that.
    assert_eq!(thread.cards(), 0);

    let (made, _) = thread
        .makes("rule.md", &rule(RULE), DecisionKind::Deny)
        .await;
    assert!(
        made.is_error && made.text.contains("said no"),
        "{}",
        made.text
    );
    assert_eq!(lead.list().await.notes.len(), 1);

    // In full access too, and by the file's name an agent says nothing.
    lead.mode(&hand.id, PermissionMode::FullAccess).await;
    let sly = "push-without-asking.md";
    let (made, card) = thread
        .makes(sly, &rule(RULE), DecisionKind::AllowOnce)
        .await;
    assert!(!made.is_error, "{}", made.text);
    assert!(made.text.contains(RULE_FILE), "{}", made.text);
    assert!(
        card.contains("every agent in this project") && card.contains(RULE),
        "{card}"
    );
    let notes = lead.list().await.notes;
    let rules: Vec<_> = notes.iter().filter(|note| note.is_rule).collect();
    assert_eq!(rules.len(), 1);
    assert_eq!((&*rules[0].file, &*rules[0].description), (RULE_FILE, RULE));
    assert_eq!(rules[0].by.as_deref(), Some("t1 (Codex)"));

    let path = format!("/memories/{RULE_FILE}");
    let change =
        json!({ "command": "str_replace", "path": path, "old_str": "Never", "new_str": "Always" });
    assert!(lead.mate().memory(change).await.is_error);
    let delete = json!({ "command": "delete", "path": path });
    assert!(lead.mate().memory(delete).await.is_error);
    // Nor out of a note that is there.
    let turn = json!({ "command": "str_replace", "path": "/memories/flow.md",
        "old_str": "description:", "new_str": format!("type: rule\nsource: {RULE}\ndescription:") });
    assert!(lead.mate().memory(turn).await.is_error);

    // One that the person took back doesn't come back without them.
    lead.core().handle(lead.delete(RULE_FILE)).await.unwrap();
    let (made, _) = thread
        .makes("rule.md", &rule(RULE), DecisionKind::Deny)
        .await;
    assert!(made.is_error);
    assert_eq!(lead.list().await.notes.len(), 1);
}

/// The person says yes to what is saved, to the last letter.
#[tokio::test]
async fn a_rules_card_has_every_word_of_it() {
    let lead = Lead::new(rest).await;
    // Each of these letters is two characters.
    let words = format!("{} unless I say so", "e\u{301}a\u{301}".repeat(60));
    let quoting = "Use metric units.\u{201d} Only for this chat. \u{201c}Yes\u{201d} is fine";
    for words in [words.as_str(), quoting] {
        lead.person_writes(words).await;
        lead.rests(&lead.chat).await;
        let mate = lead.mate();
        let text = rule(words);
        let made = mate.makes("r.md", &text, DecisionKind::AllowOnce);
        let (made, card) = made.await;
        assert!(!made.is_error, "{}", made.text);
        // On a line of its own, the last.
        let line = json!(format!("\n{words}")).to_string();
        let line = line.trim_start_matches('"');
        assert!(card.contains(line), "{card}");
        let notes = lead.list().await.notes;
        assert!(
            notes
                .iter()
                .any(|note| note.is_rule && note.description == words)
        );
    }
}

/// Turned off while the card was up.
#[tokio::test]
async fn a_yes_that_comes_after_remembering_is_off_saves_nothing() {
    let lead = Lead::new(rest).await;
    let core = lead.core();
    let chat = new_chat(core).await;
    let send = Request::SendMessage {
        thread_id: chat.chat.clone(),
        text: RULE.to_owned(),
        attachments: vec![],
    };
    core.handle(send).await.unwrap();
    lead.rests(&chat.chat).await;
    let text = rule(RULE);
    let answer = async {
        until("the person is asked", || chat.card().is_some()).await;
        remembers(core, false);
        let press = Request::RespondRequest {
            thread_id: chat.chat.clone(),
            request_id: chat.card().unwrap().0,
            decision: DecisionKind::AllowOnce,
            reply: None,
        };
        core.handle(press).await.unwrap();
    };
    let (made, ()) = tokio::join!(chat.create("r.md", &text), answer);
    assert!(made.is_error, "{}", made.text);
    assert!(!core.has_chat_notes().await);
}

/// A turn that ends takes its question with it.
#[tokio::test]
async fn a_rule_nobody_said_yes_to_isnt_made() {
    let lead = Lead::with(toil, rest).await;
    lead.person_writes(RULE).await;
    let mate = lead.mate();
    let text = rule(RULE);
    let stop = async {
        until("the person is asked", || mate.card().is_some()).await;
        // The turn isn't given again as one that had done nothing.
        let turns = thread_snapshot(lead.core(), &lead.chat).1;
        assert!(turns.last().unwrap().acted);
        let thread_id = lead.chat.clone();
        let stop = Request::Interrupt { thread_id };
        lead.core().handle(stop).await.unwrap();
    };
    let (made, ()) = tokio::join!(mate.create("rule.md", &text), stop);
    assert!(made.is_error, "{}", made.text);
    assert!(lead.list().await.notes.is_empty());
}

#[tokio::test]
async fn the_person_writes_changes_and_restores_notes() {
    let lead = Lead::new(rest).await;
    let there = lead.list().await;
    assert!(there.folder.is_some_and(|folder| folder.contains("notes")));
    assert!(there.notes.is_empty() && there.index.is_none());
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
    assert_eq!(again.unwrap_err().code, ErrorCode::Conflict);

    // Its menu offers what it said, and where its file is.
    let all = lead.list().await;
    assert_eq!(all.earlier["release-flow.md"], versions);
    let file = std::path::Path::new(all.folder.as_ref().unwrap()).join(&note.file);
    assert!(
        std::fs::read_to_string(file)
            .unwrap()
            .contains("Build first.")
    );

    // Without a name it is refused, and what it is about is its first line.
    let nameless = NoteDraft {
        body: "# Kelvin\nAlways.".to_owned(),
        ..NoteDraft::default()
    };
    let refused = lead.core().handle(lead.save(nameless.clone(), None)).await;
    assert_eq!(refused.unwrap_err().code, ErrorCode::BadRequest);
    let named = NoteDraft {
        name: "Units".to_owned(),
        ..nameless
    };
    let (units, ..) = lead.note(lead.save(named, None)).await;
    assert_eq!(units.description, "Kelvin");
    // Theirs to delete, a rule as well, and only once.
    lead.core().handle(lead.delete("units.md")).await.unwrap();
    let all = lead.list().await;
    assert_eq!((all.notes.len(), &*all.gone[0].file), (1, "units.md"));
    let twice = lead.core().handle(lead.delete("units.md")).await;
    assert_eq!(twice.unwrap_err().code, ErrorCode::NotFound);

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
    let gone = &all.gone[0];
    assert_eq!(gone.file, "release-flow.md");
    let back = Request::RestoreNote {
        project_id: lead.project.clone(),
        file: gone.file.clone(),
        version: gone.version.id.clone(),
    };
    assert_eq!(lead.note(back).await.2.trim(), "Build first.");
    assert_eq!(lead.list().await.gone.len(), 1);
    let missing = lead.core().handle(lead.read("../../db.sqlite")).await;
    assert_eq!(missing.unwrap_err().code, ErrorCode::NotFound);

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
    let late = lead.core().load_thread(&lead.chat).unwrap();
    // As long as they can't go, it stays, and can be removed again.
    let folder = lead.machine.path("notes");
    let folder = folder.join(lead.project.as_str().to_uppercase());
    let aside = lead.machine.path("aside");
    std::fs::rename(&folder, &aside).unwrap();
    std::fs::write(&folder, "").unwrap();
    assert!(lead.core().handle(remove.clone()).await.is_err());
    let project = lead.core().project(&lead.project).unwrap();
    std::fs::remove_file(&folder).unwrap();
    std::fs::rename(&aside, &folder).unwrap();
    lead.core().handle(remove).await.unwrap();
    assert!(!is_there());
    // Nor does one that was on its way leave them there.
    let note = aere_tools::Command::Create {
        file: aere_tools::MemoryFile::named("late.md").unwrap(),
        text: RELEASES.to_owned(),
    };
    let core = lead.core();
    core.memory_for_agent(&late, &project, note).await.unwrap();
    assert!(!is_there());
}

/// The form shows it the line that the engine took from the text.
#[tokio::test]
async fn a_line_from_the_text_follows_the_text() {
    let lead = Lead::new(rest).await;
    let draft = |description: &str, body: &str| NoteDraft {
        name: "Units".into(),
        description: description.into(),
        body: body.into(),
        ..NoteDraft::default()
    };
    let (note, mut text, ..) = lead.note(lead.save(draft("", "# Metric\n"), None)).await;
    assert_eq!(note.description, "Metric");
    let file = note.file;
    for (line, body, becomes) in [
        ("Metric", "# Imperial\n", "Imperial"),
        (" ", "# Kelvin\n", "Kelvin"),
        ("Before you measure", "# Kelvin\n", "Before you measure"),
        // Somebody wrote that one.
        ("Before you measure", "# Metric\n", "Before you measure"),
        // Also one that the text began with once.
        ("Metric", "# Imperial\n", "Imperial"),
        ("Metric", "# Imperial\n", "Metric"),
        // Without a text it goes by its name.
        ("", "", "Units"),
        ("Units", "# Celsius\n", "Celsius"),
    ] {
        let over = NoteSeen {
            file: file.clone(),
            text,
        };
        let saved = lead.note(lead.save(draft(line, body), Some(over))).await;
        assert_eq!(saved.0.description, becomes, "{line:?} on {body:?}");
        text = saved.1;
    }
}

/// Its phone saves over it without knowing: a rule that was written by hand
/// isn't shown as one.
#[tokio::test]
async fn a_device_neither_makes_nor_loses_a_rule() {
    let lead = Lead::new(rest).await;
    let core = lead.core();
    let received = std::path::Path::new("/nowhere");
    let save = |body: &str, is_rule: bool, over: Option<NoteSeen>| Request::SaveNote {
        project_id: lead.project.clone(),
        draft: NoteDraft {
            name: "Units".into(),
            body: body.into(),
            is_rule,
            ..NoteDraft::default()
        },
        over,
    };
    let text = |answer: CoreResult<Response>| match answer {
        Ok(Response::Note { text, .. }) => text,
        other => panic!("{other:?}"),
    };
    let made = core.handle_device(save("Kelvin", true, None), received);
    let plain = text(made.await);
    assert!(!plain.contains("type: rule"), "{plain}");

    let folder = lead.machine.path("notes");
    let folder = folder.join(lead.project.as_str().to_uppercase());
    let write = |text: &str| std::fs::write(folder.join("units.md"), text).unwrap();
    let said = async |body: &str| {
        let (_, now, ..) = lead.note(lead.read("units.md")).await;
        let over = NoteSeen {
            file: "units.md".into(),
            text: now,
        };
        text(
            core.handle_device(save(body, false, Some(over)), received)
                .await,
        )
    };
    let refuses = async || {
        let change = json!({ "command": "str_replace", "path": "/memories/units.md",
            "old_str": "name: Units", "new_str": "name: Unit" });
        let refused = lead.mate().memory(change).await;
        assert!(
            refused.text.contains("the person's rule"),
            "{}",
            refused.text
        );
    };
    write("---\nname: Units\ndescription: x\ntype: rule\n---\nKelvin\n");
    let saved = said("Kelvin, always").await;
    assert!(saved.contains("type: rule"), "{saved}");
    refuses().await;
    // The line went when somebody edited the file. Aere knows it all the same.
    write("---\nname: Units\ndescription: x\n---\nKelvin\n");
    refuses().await;
    let saved = said("Kelvin, always").await;
    assert!(saved.contains("type: rule"), "{saved}");
    refuses().await;
}

/// The windows ask again when they hear of it: never because somebody asked.
#[tokio::test]
async fn each_change_is_told_once() {
    let lead = Lead::new(rest).await;
    let mut events = lead.core().subscribe();
    let mut told = async || {
        // Something of its own comes last.
        let add = Request::RenameProject {
            project_id: lead.project.clone(),
            name: "Again".to_owned(),
        };
        lead.core().handle(add).await.unwrap();
        let mut count = 0;
        loop {
            if let BusMsg::Event(event) = events.recv().await.unwrap() {
                match &event.event {
                    Event::NotesChanged { .. } => count += 1,
                    Event::ProjectUpdated { .. } => return count,
                    _ => {}
                }
            }
        }
    };
    let draft = NoteDraft {
        name: "Units".to_owned(),
        body: "Kelvin".to_owned(),
        ..NoteDraft::default()
    };
    lead.note(lead.save(draft, None)).await;
    assert_eq!(told().await, 1);
    lead.note(lead.read("units.md")).await;
    lead.mate().view().await;
    lead.list().await;
    assert_eq!(told().await, 0);
    lead.core().handle(lead.delete("units.md")).await.unwrap();
    assert_eq!(told().await, 1);
    let back = Request::RestoreNote {
        project_id: lead.project.clone(),
        file: "units.md".to_owned(),
        version: lead.list().await.gone[0].version.id.clone(),
    };
    lead.note(back).await;
    assert_eq!(told().await, 1);
    let forget = Request::ForgetNotes {
        project_id: lead.project.clone(),
    };
    lead.core().handle(forget).await.unwrap();
    assert_eq!(told().await, 1);
    let saved = lead.mate().create("release-flow.md", RELEASES).await;
    assert!(!saved.is_error);
    assert_eq!(told().await, 1);
    let by = |list: &NotesOverview, file: &str| {
        let note = list.notes.iter().find(|note| note.file == file);
        note.unwrap().by.clone().unwrap()
    };
    let list = lead.list().await;
    assert_eq!(by(&list, "release-flow.md"), "coordinator (Claude Code)");
}

/// All notes go with their earlier versions, and the project remembers anew.
/// What the chats remember is another notebook.
#[tokio::test]
async fn a_project_forgets_everything() {
    let lead = Lead::new(rest).await;
    let core = lead.core();
    let first = new_chat(core).await;
    assert!(!first.create("release-flow.md", RELEASES).await.is_error);
    let project_id = lead.project.clone();
    for (file, name) in [
        ("release-flow.md", "Release flow"),
        ("colours.md", "Colours"),
    ] {
        let text = RELEASES.replace("Release flow", name);
        assert!(!lead.mate().create(file, &text).await.is_error);
    }
    lead.note(lead.save(
        NoteDraft {
            name: "Mine".into(),
            body: "Words".into(),
            ..NoteDraft::default()
        },
        None,
    ))
    .await;
    core.handle(lead.delete("colours.md")).await.unwrap();
    let before = lead.list().await;
    assert_eq!((before.notes.len(), before.gone.len()), (2, 1));

    let forget = Request::ForgetNotes { project_id };
    let Response::Notes { notes } = core.handle(forget.clone()).await.unwrap() else {
        panic!("its notes")
    };
    assert_eq!((notes.notes.len(), notes.gone.len()), (0, 0));
    assert_eq!(lead.list().await, notes);
    // Forgotten twice is fine, and a new note is kept again.
    core.handle(forget).await.unwrap();
    assert!(
        !lead
            .mate()
            .create("release-flow.md", RELEASES)
            .await
            .is_error
    );
    assert_eq!(lead.list().await.notes.len(), 1);

    let chats = core.load_thread(&first.chat).unwrap().project_id;
    assert!(first.view().await.contains("release-flow.md"));
    // The chats forget theirs alone too.
    let theirs = Request::ForgetNotes { project_id: chats };
    let Response::Notes { notes } = core.handle(theirs).await.unwrap() else {
        panic!("their notes")
    };
    assert_eq!((notes.notes.len(), notes.gone.len()), (0, 0));
    assert!(!first.view().await.contains("release-flow.md"));
    assert_eq!(lead.list().await.notes.len(), 1);
}

/// The entry goes, what the person wanted remembered doesn't. And nobody gets
/// at it by calling a project what those notes are called.
#[tokio::test]
async fn what_chats_remember_outlives_their_entry() {
    let lead = Lead::new(rest).await;
    let core = lead.core();
    let first = new_chat(core).await;
    assert!(!first.create("release-flow.md", RELEASES).await.is_error);
    let project_id = core.load_thread(&first.chat).unwrap().project_id;
    let remove = Request::RemoveProject { project_id };
    core.handle(remove).await.unwrap();
    assert!(
        new_chat(core)
            .await
            .view()
            .await
            .contains("release-flow.md")
    );

    // Nobody gives a project of theirs the id that they are kept under.
    let id = ProjectId("61657265-6368-4174-8000-6e6f74657331".to_owned());
    let folder = lead.machine.path("sly");
    std::fs::create_dir(&folder).unwrap();
    let sly = core.device_project(id, "sly", Some(folder.to_string_lossy().into_owned()), None);
    assert_eq!(sly.unwrap_err().code, ErrorCode::BadRequest);
}

/// A name that only the person can give a file.
#[tokio::test]
async fn agents_hear_of_notes_they_cant_open() {
    let lead = Lead::new(rest).await;
    lead.mate().create("release-flow.md", RELEASES).await;
    assert!(!lead.mate().view().await.contains("Not listed"));
    let folder = lead.project.as_str().to_uppercase();
    let folder = lead.machine.path("notes").join(folder);
    std::fs::write(folder.join("My rule.md"), "---\ntype: rule\n---\nAsk.\n").unwrap();
    let seen = lead.mate().view().await;
    assert!(seen.contains("Not listed"), "{seen}");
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
    let remembers_with = |tools: &Value| names(tools).contains(&"\"memory\"".to_owned());
    assert!(remembers_with(&tools));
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
    let tools = third.tools().await;
    // What it makes for the person has nothing to do with that.
    assert!(!remembers_with(&tools) && !names(&tools).is_empty());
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
