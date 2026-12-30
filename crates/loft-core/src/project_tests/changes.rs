// Changed for Aere Agents: new here.
//! What agents change about their project, from their call to the person's
//! answer, Undo and Put Back.

use super::models::machine;
use super::*;
use loft_protocol::{
    AgentsMay, ChangeState, ContextChange, DecisionKind, ErrorCode, Event, MadeChange, MessageFrom,
    ProjectContext, RequestId, RequestStatus, RuntimeRequest, SecretString,
};
use std::collections::BTreeMap;

/// Works with the right key alone.
const SERVER: &str = r#"#!/bin/sh
[ "$PARCEL_KEY" = "right-key" ] || { echo "bad key: $PARCEL_KEY" >&2; exit 1; }
while [ -e "$0.waits" ]; do sleep 0.01; done
while IFS= read -r line; do
  case "$line" in
    *'"initialize"'*) echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18"}}' ;;
    *'"tools/list"'*) echo '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"track"},{"name":"send it"}]}}' ;;
  esac
done
"#;
const KEY: &str = "PARCEL_KEY";
const RIGHT: &str = "right-key";

type Keys = BTreeMap<String, SecretString>;

fn keys(value: &str) -> Keys {
    [(KEY.to_owned(), SecretString::new(value))].into()
}

async fn lead() -> Lead {
    let mut machine = machine();
    machine.paths = Some(loft_config::Paths::new(machine.path("home")));
    loft_config::write_program(&machine.path("parcels"), SERVER).unwrap();
    Lead::on(machine).await
}

impl Lead {
    async fn sets_up(&self, kind: &str, with: Value) -> Answered {
        self.call("project_setup", json!({ "kind": kind, "with": with }))
            .await
    }

    /// The coordinator asks for the tool.
    async fn wants_parcels(&self) -> Answered {
        let run = self.machine.path("parcels").to_string_lossy().into_owned();
        let with = json!({ "name": "Parcels", "run": run, "keys": [KEY] });
        self.sets_up("tool", with).await
    }

    fn open(&self) -> Vec<RuntimeRequest> {
        let (_, _, _, mut requests) = thread_snapshot(&self.daemon.core, &self.chat);
        requests.retain(|r| r.status == RequestStatus::Open);
        requests
    }

    async fn allows(&self, request: &RequestId, keys: Keys) -> Result<(), String> {
        let allow = Request::AllowChange {
            thread_id: self.chat.clone(),
            request_id: request.clone(),
            keys,
        };
        let allowed = self.daemon.core.handle(allow).await;
        allowed.map(|_| ()).map_err(|err| err.message)
    }

    /// Yes to the only one that waits, and it is made or not.
    async fn allows_it(&self, keys: Keys) -> String {
        let open = self.open();
        assert_eq!(open.len(), 1, "{open:?}");
        let before = self.news().len();
        self.allows(&open[0].id, keys).await.unwrap();
        assert!(self.open().is_empty());
        self.hears_news(before).await
    }

    /// What the agent was told of its changes.
    fn news(&self) -> Vec<String> {
        let told = delivered(&self.daemon.core, &self.chat);
        let of_change = told
            .into_iter()
            .filter(|(_, from)| *from == Some(MessageFrom::Change));
        of_change.map(|(text, _)| text).collect()
    }

    async fn hears_news(&self, before: usize) -> String {
        until("it is told", || self.news().len() > before).await;
        until("it is over", || self.daemon.core.changes_under_way() == 0).await;
        self.rests(&self.chat).await;
        self.news().pop().unwrap()
    }

    async fn context(&self) -> ProjectContext {
        let project_id = self.project.clone();
        let asked = Request::ProjectContext { project_id };
        match self.daemon.core.handle(asked).await {
            Ok(Response::ProjectContext { context }) => context,
            other => panic!("{other:?}"),
        }
    }

    async fn gives(&self, change: ContextChange) -> ProjectContext {
        let change = Request::ChangeProjectContext {
            project_id: self.project.clone(),
            change,
        };
        match self.daemon.core.handle(change).await {
            Ok(Response::ProjectContext { context }) => context,
            other => panic!("{other:?}"),
        }
    }

    async fn may(&self, may: AgentsMay) {
        self.gives(ContextChange::AgentsMay { may }).await;
    }

    async fn writes_text(&self, text: &str) {
        let over = self.context().await.instructions;
        let text = text.to_owned();
        self.gives(ContextChange::Instructions { text, over }).await;
    }

    async fn undoes(&self, change: &MadeChange, is_undone: bool) -> Result<Option<String>, String> {
        let set = Request::SetChangeUndone {
            project_id: self.project.clone(),
            id: change.id.clone(),
            is_undone,
        };
        match self.daemon.core.handle(set).await {
            Ok(Response::ChangeSet { left }) => Ok(left),
            Ok(other) => panic!("{other:?}"),
            Err(err) => Err(err.message),
        }
    }

    async fn newest(&self) -> MadeChange {
        self.context().await.changes.remove(0)
    }

    fn kit(&self) -> aere_kit::Kit {
        self.daemon.core.kit_of(&self.project).unwrap()
    }

    /// The files of the daemon's that have it.
    fn files_with(&self, words: &str) -> Vec<String> {
        let (mut folders, mut found) = (vec![self.machine.path("")], Vec::new());
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() && !path.is_symlink() {
                    folders.push(path);
                } else if std::fs::read(&path)
                    .is_ok_and(|text| text.windows(words.len()).any(|it| it == words.as_bytes()))
                {
                    found.push(path.file_name().unwrap().to_string_lossy().into_owned());
                }
            }
        }
        found.sort();
        found
    }
}

fn skill(name: &str, text: &str) -> Value {
    json!({ "name": name, "description": "For the parcels", "text": text })
}

fn no_keys() -> Keys {
    Keys::new()
}

/// The tool is tried with the key before it is there, and the key goes
/// nowhere else.
#[tokio::test]
async fn a_tool_comes_with_the_person_s_yes_and_key() {
    let lead = lead().await;
    let asked = lead.wants_parcels().await;
    assert!(!asked.is_error, "{}", asked.text);
    assert!(asked.text.contains("They type the key on the card"));
    let open = lead.open();
    let change = open[0].change().unwrap();
    assert_eq!(change.keys(), [KEY]);
    assert!(change.tool.unwrap().is_program);
    assert!(lead.context().await.tools.is_empty());

    // Not without it, nor with another one.
    let id = &open[0].id;
    assert!(lead.allows(id, no_keys()).await.is_err());
    let other = [("OTHER".to_owned(), SecretString::new("x"))].into();
    assert!(lead.allows(id, other).await.is_err());
    assert_eq!(lead.open().len(), 1);

    let news = lead.allows_it(keys(RIGHT)).await;
    assert!(
        news.starts_with("The person said yes. Parcels is in the project now (server parcels_")
    );
    assert!(news.contains("with: track, send it."), "{news}");
    assert!(news.ends_with("when your agent next starts."), "{news}");
    let context = lead.context().await;
    assert_eq!(context.tools[0].name, "Parcels");
    assert!(context.tools[0].is_on && context.tools[0].problem.is_none());
    assert_eq!(context.changes.len(), 1);
    assert_eq!(context.changes[0].by, "Claude Code");
    // (The stand-in for the server knows it.)
    assert_eq!(lead.files_with(RIGHT), ["keys.json", "parcels"]);
    assert_eq!(lead.cards().len(), 1, "one line: {:?}", lead.cards());
}

#[tokio::test]
async fn a_tool_that_doesn_t_work_is_not_added() {
    let lead = lead().await;
    lead.wants_parcels().await;
    let news = lead.allows_it(keys("wrong-key")).await;
    let failed = "The person said yes. But it couldn\u{2019}t be done, and nothing was changed: ";
    assert!(news.starts_with(failed), "{news}");
    // (It said the key, which nobody passes on.)
    assert!(news.contains("bad key: "), "{news}");
    assert_eq!(lead.files_with("wrong-key"), [""; 0]);
    let context = lead.context().await;
    assert!(context.tools.is_empty() && context.changes.is_empty());
    // It may ask again.
    assert!(!lead.wants_parcels().await.is_error);
}

#[tokio::test]
async fn a_no_changes_nothing_and_no_other_answer_is_a_yes() {
    let lead = lead().await;
    lead.sets_up("skill", skill("parcels", "Track them.")).await;
    let request = lead.open().remove(0);
    let respond = |decision| Request::RespondRequest {
        thread_id: lead.chat.clone(),
        request_id: request.id.clone(),
        decision,
        reply: None,
    };
    for yes in [DecisionKind::AllowOnce, DecisionKind::AllowSession] {
        let refused = lead.daemon.core.handle(respond(yes)).await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::BadRequest);
        let received = lead.machine.path("received");
        let from_afar = lead.daemon.core.handle_device(respond(yes), &received);
        assert!(from_afar.await.is_err());
    }
    // Nor does an agent answer it.
    let allow = Request::AllowChange {
        thread_id: lead.chat.clone(),
        request_id: request.id.clone(),
        keys: no_keys(),
    };
    let own = lead.daemon.core.handle_agent(allow, &lead.agent).await;
    assert_eq!(own.unwrap_err().code, ErrorCode::Forbidden);
    assert_eq!(lead.open().len(), 1);

    let before = lead.news().len();
    let no = respond(DecisionKind::Deny);
    lead.daemon.core.handle(no).await.unwrap();
    let news = lead.hears_news(before).await;
    assert!(news.starts_with("The person said no to \u{201c}"), "{news}");
    assert!(lead.context().await.skills.is_empty());
    let late = lead.allows(&request.id, no_keys()).await;
    assert!(late.is_err(), "it was answered");
}

#[tokio::test]
async fn a_thread_s_question_waits_in_its_own_chat() {
    let lead = lead().await;
    let thread = lead.thread("Look.").await;
    lead.rests(&thread.id).await;
    let (_key, agent) = crate::tests::agent_of(&lead.daemon.core, &thread.id);
    let with = json!({ "kind": "skill", "with": skill("parcels", "Track them.") });
    let asked = call(&lead.daemon.core, &agent, "project_setup", with).await;
    assert!(!asked.is_error, "{}", asked.text);
    let (_, _, _, requests) = thread_snapshot(&lead.daemon.core, &thread.id);
    let request = requests.last().unwrap().id.clone();
    // The coordinator's card says it, but takes no yes.
    let press = Request::PressCard {
        project_id: lead.project.clone(),
        thread_id: thread.id.clone(),
        request_id: request.clone(),
        press: loft_protocol::CardPress::AllowOnce,
    };
    assert!(lead.daemon.core.handle(press).await.is_err());
    let allow = Request::AllowChange {
        thread_id: thread.id.clone(),
        request_id: request,
        keys: no_keys(),
    };
    lead.daemon.core.handle(allow).await.unwrap();
    until("the thread hears", || {
        let told = delivered(&lead.daemon.core, &thread.id);
        told.iter()
            .any(|(_, from)| *from == Some(MessageFrom::Change))
    })
    .await;
    assert!(lead.newest().await.by.starts_with("Codex in t"));
}

/// Only so many wait, and none twice.
#[tokio::test]
async fn only_so_many_wait() {
    let lead = lead().await;
    let thread = lead.thread("Look.").await;
    lead.rests(&thread.id).await;
    let core = &lead.daemon.core;
    let (_key, agent) = crate::tests::agent_of(core, &thread.id);
    let add = async |name: &str| {
        let with = json!({ "kind": "skill", "with": skill(name, "Do it.") });
        call(core, &agent, "project_setup", with).await
    };
    let ask = async || {
        let question = json!({ "question": "Which one?" });
        call(core, &agent, "ask_person", question).await
    };
    assert!(!add("one").await.is_error);
    let again = add("one").await;
    assert_eq!(again.text, "That already waits for the person.");
    assert!(!ask().await.is_error);
    assert!(!add("two").await.is_error);
    let full = add("three").await;
    assert_eq!(full.text, "3 questions already wait for the person.");
    assert!(ask().await.is_error);
    let (_, _, _, requests) = thread_snapshot(core, &thread.id);
    assert_eq!(requests.len(), aere_tools::limits::QUESTIONS);
}

/// What the person sees is what is made, or nothing is, and the agent hears
/// why.
#[tokio::test]
async fn a_yes_is_to_how_it_was_when_asked() {
    let lead = lead().await;
    lead.writes_text("Be kind.").await;
    let brief = json!({ "text": "Be brief." });
    lead.sets_up("instructions", brief.clone()).await;
    let change = lead.open()[0].change().unwrap().instructions.unwrap();
    assert_eq!((&*change.old, &*change.new), ("Be kind.", "Be brief."));
    lead.writes_text("Be very kind.").await;
    let news = lead.allows_it(no_keys()).await;
    assert!(news.ends_with("nothing was changed: It was changed meanwhile."));
    let context = lead.context().await;
    assert_eq!(context.instructions, "Be very kind.");
    assert!(context.changes.is_empty());

    lead.sets_up("instructions", brief).await;
    let news = lead.allows_it(no_keys()).await;
    assert!(news.contains("instructions are changed."), "{news}");
    assert_eq!(lead.context().await.instructions, "Be brief.");
}

/// Threads whose agent nobody picked are the coordinator's: with another one
/// the same change would mean something else than on the card.
#[tokio::test]
async fn a_yes_to_a_model_is_for_the_agent_on_the_card() {
    for with in [
        json!({ "threads": "opus" }),
        json!({ "coordinator": "haiku" }),
    ] {
        let lead = lead().await;
        lead.sets_up("models", with.clone()).await;
        assert_eq!(lead.open().len(), 1, "{with}");
        let before = lead.defaults();
        let mut chat = lead.daemon.core.load_thread(&lead.chat).unwrap();
        chat.harness = HarnessId(HAND.into());
        let now = vec![Event::ThreadUpdated { thread: chat }];
        lead.daemon.core.commit(now).unwrap();
        let news = lead.allows_it(no_keys()).await;
        assert!(news.ends_with("It was changed meanwhile."), "{news}");
        assert_eq!(lead.defaults(), before);
    }
}

#[tokio::test]
async fn nothing_is_asked_for_what_is_so_already_or_can_t_be_seen() {
    let lead = lead().await;
    lead.writes_text("Be kind.\n").await;
    let same = lead.sets_up("instructions", json!({ "text": "Be kind." }));
    assert!(same.await.text.starts_with("That is how it is already."));
    let hidden = skill("parcels", "Track\u{E0041} them.");
    assert!(lead.sets_up("skill", hidden).await.is_error);
    let hidden = json!({ "text": "Be\u{E0041} brief." });
    let refused = lead.sets_up("instructions", hidden).await;
    assert!(
        refused
            .text
            .starts_with("It has characters that don't show")
    );
    assert!(lead.open().is_empty());
    lead.may(AgentsMay::Alone).await;
    lead.sets_up("skill", skill("parcels", "Track them.")).await;
    lead.hears_news(0).await;
    let taken = lead.sets_up("skill", skill("parcels", "Send them.")).await;
    assert_eq!(
        taken.text,
        "This project already has a skill called parcels."
    );
    assert!(lead.open().is_empty());
}

#[tokio::test]
async fn never_means_that_there_is_no_such_tool() {
    let lead = lead().await;
    let has_it = async || {
        let tools = lead.daemon.core.agent_tools(&lead.chat).await.unwrap();
        let Response::Json { value } = tools else {
            panic!("no tools")
        };
        value.to_string().contains("project_setup")
    };
    assert!(has_it().await);
    lead.sets_up("skill", skill("parcels", "Track them.")).await;
    lead.may(AgentsMay::Never).await;
    assert!(!has_it().await);
    let refused = lead.call("project_setup", json!({})).await;
    assert!(refused.is_error && refused.text.starts_with("The person doesn't let agents"));
    // What was asked before is still the person's to answer.
    let news = lead.allows_it(no_keys()).await;
    assert!(
        news.contains("The skill parcels is in the project now."),
        "{news}"
    );
}

/// Never by themselves: what runs outside of their own sandbox.
#[tokio::test]
async fn by_themselves_covers_no_programs() {
    let lead = lead().await;
    lead.may(AgentsMay::Alone).await;
    lead.wants_parcels().await;
    assert_eq!(lead.open().len(), 1);
    lead.sets_up("skill", skill("runs", "Now: !`date`")).await;
    assert_eq!(lead.open().len(), 2);
    let made = lead.sets_up("skill", skill("parcels", "Track them.")).await;
    assert!(
        made.text.starts_with("Aere is making the change."),
        "{}",
        made.text
    );
    let news = lead.hears_news(0).await;
    assert!(
        news.starts_with("The skill parcels is in the project now."),
        "{news}"
    );
    assert_eq!(lead.open().len(), 2);
    assert_eq!(lead.context().await.skills.len(), 1);
}

/// Each gives the agent another turn: that has an end, until the person
/// writes.
#[tokio::test]
async fn by_themselves_has_an_end() {
    let lead = lead().await;
    lead.may(AgentsMay::Alone).await;
    for nth in 0..5 {
        let made = lead
            .sets_up("skill", skill(&format!("s{nth}"), "Do it."))
            .await;
        assert!(made.text.starts_with("Aere is making"), "{}", made.text);
        lead.hears_news(nth).await;
        until("it is over", || lead.daemon.core.changes_under_way() == 0).await;
    }
    let asked = lead.sets_up("skill", skill("s5", "Do it.")).await;
    assert!(asked.text.starts_with("Asked."), "{}", asked.text);
    lead.person_writes("Go on.").await;
    let made = lead.sets_up("skill", skill("s6", "Do it.")).await;
    assert!(made.text.starts_with("Aere is making"), "{}", made.text);
}

#[tokio::test]
async fn models_are_those_that_the_agents_offer() {
    let lead = lead().await;
    let none = lead.sets_up("models", json!({ "threads": "Gpt 1" })).await;
    let offers = "Claude Code doesn't offer Gpt 1. It offers: Opus 5.6, Sonnet 5.6, Haiku 5.5.";
    assert_eq!(none.text, offers);
    let unknown = lead.sets_up("models", json!({ "threads_agent": "nobody" }));
    assert!(unknown.await.text.starts_with("threads_agent is one of "));
    let gone = lead.sets_up("models", json!({ "threads_agent": "opencode" }));
    assert!(gone.await.text.contains("isn't set up on this computer"));

    let with = json!({ "coordinator": "haiku 5.5", "threads_agent": "codex", "threads": "sol" });
    lead.sets_up("models", with).await;
    let change = lead.open()[0].change().unwrap();
    let shown: Vec<_> = change.models.iter().map(|m| (&*m.old, &*m.new)).collect();
    let threads = (
        "Claude Code \u{b7} Automatic (Sonnet 5.6)",
        "Codex \u{b7} GPT-6.2-Sol",
    );
    assert_eq!(shown, [("Automatic (Opus 5.6)", "Haiku 5.5"), threads]);
    let before = lead.defaults();
    lead.allows_it(no_keys()).await;
    let after = lead.defaults();
    assert_eq!(after.coordinator["claude"], "haiku");
    assert_eq!(after.agent.as_ref().map(HarnessId::as_str), Some(HAND));
    assert_eq!(after.model.as_deref(), Some("sol"));

    let made = lead.newest().await;
    lead.undoes(&made, true).await.unwrap();
    assert_eq!(lead.defaults(), before);
    lead.undoes(&made, false).await.unwrap();
    assert_eq!(lead.defaults(), after);
    // Not over what the person picked since.
    lead.picks(loft_protocol::project_models::Seat::Coordinator, LEAD, None)
        .await;
    let refused = lead.undoes(&made, true).await.unwrap_err();
    assert!(refused.starts_with("Another model was picked since."));
}

#[tokio::test]
async fn undo_takes_the_tool_out_and_put_back_brings_it_with_its_key() {
    let lead = lead().await;
    lead.wants_parcels().await;
    lead.allows_it(keys(RIGHT)).await;
    let made = lead.newest().await;
    assert_eq!(lead.undoes(&made, true).await, Ok(None));
    let context = lead.context().await;
    assert!(context.tools.is_empty() && context.changes[0].is_undone);
    assert_eq!(lead.undoes(&made, true).await, Ok(None), "it is already");
    assert_eq!(lead.undoes(&made, false).await, Ok(None));
    let tool = lead.context().await.tools.remove(0);
    assert!(tool.is_on && tool.problem.is_none(), "{tool:?}");
}

/// Later its key is gone for good, and the person types it again.
#[tokio::test]
async fn a_tool_that_is_back_without_its_key_says_so() {
    let lead = lead().await;
    lead.wants_parcels().await;
    lead.allows_it(keys(RIGHT)).await;
    let made = lead.newest().await;
    lead.undoes(&made, true).await.unwrap();
    let lead = lead.again().await;
    let left = lead.undoes(&made, false).await.unwrap().unwrap();
    assert!(left.starts_with("Parcels is back, but off: type its key again"));
    let tool = lead.context().await.tools.remove(0);
    assert!(!tool.is_on);
    assert_eq!(tool.key_names, [KEY]);
    // Not even the person turns it on without one.
    let on = Request::ChangeProjectContext {
        project_id: lead.project.clone(),
        change: ContextChange::TurnTool {
            id: tool.id,
            is_on: true,
        },
    };
    assert!(lead.daemon.core.handle(on).await.is_err());
}

/// Undo takes back what the agent did, not what somebody did since.
#[tokio::test]
async fn undo_leaves_what_the_person_changed_since() {
    let lead = lead().await;
    lead.sets_up("skill", skill("parcels", "Track them.")).await;
    lead.allows_it(no_keys()).await;
    let parcels = lead.newest().await;
    let folder = lead.context().await.skills[0].path.clone();
    let file = PathBuf::from(folder).join("SKILL.md");
    let written = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, format!("{written}Mine.\n")).unwrap();
    let refused = lead.undoes(&parcels, true).await.unwrap_err();
    assert!(
        refused.starts_with("parcels was changed since."),
        "{refused}"
    );
    std::fs::write(&file, written).unwrap();
    assert_eq!(lead.undoes(&parcels, true).await, Ok(None));
    assert!(lead.context().await.skills.is_empty());
    assert_eq!(lead.undoes(&parcels, false).await, Ok(None));
    assert_eq!(lead.context().await.skills.len(), 1);

    lead.sets_up("instructions", json!({ "text": "Be brief." }))
        .await;
    lead.allows_it(no_keys()).await;
    let brief = lead.newest().await;
    lead.writes_text("Be brief, please.").await;
    let refused = lead.undoes(&brief, true).await.unwrap_err();
    assert!(refused.starts_with("The instructions were changed since."));
    lead.writes_text("Be brief.").await;
    lead.undoes(&brief, true).await.unwrap();
    assert_eq!(lead.context().await.instructions, "");
}

#[tokio::test]
async fn undo_leaves_a_tool_that_the_person_changed_since() {
    let lead = lead().await;
    lead.wants_parcels().await;
    lead.allows_it(keys(RIGHT)).await;
    let made = lead.newest().await;
    let tool = lead.context().await.tools.remove(0);
    let draft = loft_protocol::ToolDraft {
        id: tool.id,
        name: tool.name,
        target: format!("{} --more", tool.target),
        keys: vec![loft_protocol::ToolKey {
            name: KEY.into(),
            value: None,
        }],
    };
    lead.gives(ContextChange::SaveTool { draft }).await;
    let refused = lead.undoes(&made, true).await.unwrap_err();
    assert!(
        refused.starts_with("Parcels was changed since."),
        "{refused}"
    );
    assert_eq!(lead.context().await.tools.len(), 1);
}

/// The agent has what is new only once its program starts again: it does as
/// soon as the agent rests, but not over what it left running.
#[tokio::test]
async fn the_agent_starts_again_to_have_what_is_new() {
    let mut machine = machine();
    machine.paths = Some(loft_config::Paths::new(machine.path("home")));
    machine.scripts = Machine::new(rest, super::rules::obey).scripts;
    let lead = Lead::on(machine).await;
    lead.may(AgentsMay::Alone).await;
    let core = &lead.daemon.core;
    let runs = |log: &Log| (log.ran_on.len(), log.ended);
    let now = || runs(&crate::lock(&lead.machine.log));
    lead.person_writes("Begin.").await;
    lead.rests(&lead.chat).await;
    let (began, ended) = now();
    lead.sets_up("skill", skill("one", "Do it.")).await;
    lead.hears_news(0).await;
    until("it ended and began", || now() == (began + 1, ended + 1)).await;

    // A thread with a subagent at work is told, and goes on as it is.
    let thread = lead.thread("do: helper").await.id;
    until("its subagent works", || {
        !core.load_thread(&thread).unwrap().waiting_on.is_empty()
    })
    .await;
    let (_key, agent) = crate::tests::agent_of(core, &thread);
    let before = now();
    let with = json!({ "kind": "skill", "with": skill("two", "Do it.") });
    call(core, &agent, "project_setup", with).await;
    until("it hears", || {
        let told = delivered(core, &thread);
        (told.iter()).any(|(_, from)| *from == Some(MessageFrom::Change))
    })
    .await;
    assert_eq!(now(), before);
}

/// The person signs in to it afterwards.
#[tokio::test]
async fn a_tool_that_wants_a_sign_in_is_added() {
    let lead = lead().await;
    let (there, _) = super::tools::site();
    let with = json!({ "name": "Letters", "run": there });
    lead.sets_up("tool", with).await;
    let news = lead.allows_it(no_keys()).await;
    assert!(news.contains("the person has to sign in to it first"));
    assert!(lead.context().await.tools[0].sign_in.is_wanted);
    // Put back when the sign-in is gone, it says that too.
    let made = lead.newest().await;
    lead.undoes(&made, true).await.unwrap();
    let lead = lead.again().await;
    let left = lead.undoes(&made, false).await.unwrap().unwrap();
    assert!(left.contains("sign in to it again"), "{left}");
}

/// Instructions and models that are asked for together come and go together.
#[tokio::test]
async fn one_yes_is_to_all_of_it() {
    let lead = lead().await;
    let with = json!({ "text": "Be brief.", "coordinator": "haiku" });
    let seat = loft_protocol::project_models::Seat::Coordinator;
    lead.sets_up("instructions", with.clone()).await;
    lead.picks(seat, LEAD, Some("sonnet")).await;
    let news = lead.allows_it(no_keys()).await;
    assert!(news.contains("nothing was changed"), "{news}");
    assert_eq!(lead.context().await.instructions, "");
    lead.picks(seat, LEAD, None).await;
    lead.sets_up("instructions", with).await;
    let news = lead.allows_it(no_keys()).await;
    assert!(news.contains("instructions are changed. "), "{news}");
    assert!(news.contains("Haiku 5.5 now."), "{news}");

    let made = lead.newest().await;
    lead.picks(seat, LEAD, Some("sonnet")).await;
    let refused = lead.undoes(&made, true).await.unwrap_err();
    assert!(refused.starts_with("Another model was picked since."));
    assert_eq!(lead.context().await.instructions, "Be brief.");
}

#[tokio::test]
async fn a_project_that_is_put_away_is_not_changed() {
    let lead = lead().await;
    lead.sets_up("skill", skill("one", "Do it.")).await;
    lead.allows_it(no_keys()).await;
    let one = lead.newest().await;
    lead.sets_up("skill", skill("two", "Do it.")).await;
    let request = lead.open()[0].id.clone();
    let archive = Request::ArchiveProject {
        project_id: lead.project.clone(),
        archived: true,
    };
    lead.daemon.core.handle(archive).await.unwrap();
    assert!(lead.allows(&request, no_keys()).await.is_err());
    assert_eq!(lead.undoes(&one, true).await, Ok(None));
    assert!(lead.undoes(&one, false).await.is_err());
}

/// A browser may add no program to this computer, not by a yes either.
#[tokio::test]
async fn a_browser_s_yes_is_to_no_tool() {
    let lead = lead().await;
    lead.wants_parcels().await;
    let policy = crate::RemotePolicy {
        allow_terminal: false,
        ..Default::default()
    };
    let allow = Request::AllowChange {
        thread_id: lead.chat.clone(),
        request_id: lead.open()[0].id.clone(),
        keys: keys(RIGHT),
    };
    let refused = lead.daemon.core.handle_remote(allow, &policy).await;
    assert_eq!(refused.unwrap_err().code, ErrorCode::Forbidden);
    assert_eq!(lead.open().len(), 1);

    // Nor does it put one back. Anything else it may allow, and take back.
    lead.sets_up("skill", skill("parcels", "Track them.")).await;
    let request = lead
        .open()
        .into_iter()
        .find(|r| r.title.contains("parcels"));
    let allow = Request::AllowChange {
        thread_id: lead.chat.clone(),
        request_id: request.unwrap().id,
        keys: no_keys(),
    };
    lead.daemon
        .core
        .handle_remote(allow, &policy)
        .await
        .unwrap();
    lead.hears_news(0).await;
    let made = lead.newest().await;
    let turn = |is_undone| Request::SetChangeUndone {
        project_id: lead.project.clone(),
        id: made.id.clone(),
        is_undone,
    };
    let core = &lead.daemon.core;
    core.handle_remote(turn(true), &policy).await.unwrap();
    let refused = core.handle_remote(turn(false), &policy).await;
    assert_eq!(refused.unwrap_err().code, ErrorCode::Forbidden);
}

/// It types a tool's key too, on a card that shows all of it (the door sees
/// to that).
#[tokio::test]
async fn a_phone_says_yes_and_takes_it_back() {
    let lead = lead().await;
    lead.wants_parcels().await;
    let core = lead.daemon.core.clone();
    let received = lead.machine.path("received");
    let yes = Request::AllowChange {
        thread_id: lead.chat.clone(),
        request_id: lead.open()[0].id.clone(),
        keys: keys(RIGHT),
    };
    core.handle_device(yes, &received).await.unwrap();
    lead.hears_news(0).await;
    assert_eq!(lead.context().await.tools.len(), 1);
    let context = core.device_setup(&lead.project).await.unwrap().context;
    let (may, changes) = (context.agents_may, context.changes);
    assert_eq!((may, changes.len()), (AgentsMay::Ask, 1));
    let undo = Request::SetChangeUndone {
        project_id: lead.project.clone(),
        id: changes[0].id.clone(),
        is_undone: true,
    };
    core.handle_device(undo, &received).await.unwrap();
    assert!(lead.context().await.tools.is_empty());
    let never = core.set_device_agents_may(&lead.project, AgentsMay::Never);
    never.await.unwrap();
    let context = core.device_setup(&lead.project).await.unwrap().context;
    let (may, changes) = (context.agents_may, context.changes);
    assert!(may == AgentsMay::Never && changes[0].is_undone);
}

/// What a daemon that was ended was at: there or not, and the agent is told.
#[tokio::test]
async fn what_was_cut_off_is_told_once_the_daemon_is_back() {
    for is_there in [true, false] {
        let lead = lead().await;
        lead.sets_up("skill", skill("parcels", "Track them.")).await;
        lead.allows_it(no_keys()).await;
        let kit = lead.kit();
        // As it was when the daemon was ended.
        let working = |changes: &mut aere_kit::Changes| {
            changes.records[0]["state"] = json!(ChangeState::Working);
            Ok(())
        };
        kit.edit_changes(working).unwrap();
        if !is_there {
            kit.remove_skill("parcels").unwrap();
        }
        let before = lead.news().len();
        let lead = lead.again().await;
        until("it is told", || lead.news().len() > before).await;
        let news = lead.news().pop().unwrap();
        assert_eq!(news.contains("is in the project now"), is_there, "{news}");
        assert_eq!(news.contains("Aere was closed meanwhile."), !is_there);
        assert_eq!(lead.context().await.changes.len(), usize::from(is_there));
        assert_eq!(lead.cards().len(), 1);
    }
}

/// It is written down before it is begun, without the key. Nobody tries it
/// again: the key is gone.
#[tokio::test]
async fn a_tool_that_was_cut_off_isn_t_added() {
    let lead = lead().await;
    let waits = lead.machine.path("parcels.waits");
    std::fs::write(&waits, "").unwrap();
    lead.wants_parcels().await;
    let request = lead.open()[0].id.clone();
    lead.allows(&request, keys(RIGHT)).await.unwrap();
    let changes = lead.kit().changes().unwrap();
    assert_eq!(changes.records[0]["state"], json!(ChangeState::Working));
    assert!(!changes.records[0].to_string().contains(RIGHT));
    let lead = lead.again().await;
    until("it is told", || !lead.news().is_empty()).await;
    let news = lead.news().remove(0);
    assert!(news.ends_with("Aere was closed meanwhile."), "{news}");
    let context = lead.context().await;
    assert!(context.tools.is_empty() && context.changes.is_empty());
    // (The one that was cut off goes on, in a daemon that is gone.)
    std::fs::remove_file(&waits).unwrap();
}

#[tokio::test]
async fn half_of_a_change_that_was_cut_off_is_taken_back() {
    let lead = lead().await;
    lead.writes_text("Be kind.").await;
    let with = json!({ "text": "Be brief.", "coordinator": "haiku" });
    lead.sets_up("instructions", with).await;
    lead.allows_it(no_keys()).await;
    // As it was between the two.
    let seat = loft_protocol::project_models::Seat::Coordinator;
    lead.picks(seat, LEAD, None).await;
    let working = |changes: &mut aere_kit::Changes| {
        changes.records[0]["state"] = json!(ChangeState::Working);
        Ok(())
    };
    lead.kit().edit_changes(working).unwrap();
    let before = lead.news().len();
    let lead = lead.again().await;
    until("it is told", || lead.news().len() > before).await;
    let news = lead.news().pop().unwrap();
    assert!(news.ends_with("Aere was closed meanwhile."), "{news}");
    assert_eq!(lead.context().await.instructions, "Be kind.");
}

/// The daemon was ended after it was written down and before the yes was
/// taken: nobody answered yet.
#[tokio::test]
async fn a_yes_that_wasn_t_taken_is_nobody_s_failure() {
    let lead = lead().await;
    lead.sets_up("skill", skill("parcels", "Track them.")).await;
    lead.allows_it(no_keys()).await;
    let before = lead.news().len();
    let working = |changes: &mut aere_kit::Changes| {
        changes.records[0]["state"] = json!(ChangeState::Working);
        changes.records[0]["item"] = json!("another");
        Ok(())
    };
    lead.kit().edit_changes(working).unwrap();
    let lead = lead.again().await;
    let records = || lead.kit().changes().unwrap().records.len();
    until("it is forgotten", || records() == 0).await;
    assert_eq!((lead.news().len(), lead.cards().len()), (before, 1));
}

/// A chat that is gone takes no change with it.
#[tokio::test]
async fn undo_outlives_the_chat() {
    let lead = lead().await;
    let thread = lead.thread("Look.").await;
    lead.rests(&thread.id).await;
    let (_key, agent) = crate::tests::agent_of(&lead.daemon.core, &thread.id);
    lead.may(AgentsMay::Alone).await;
    let with = json!({ "kind": "skill", "with": skill("parcels", "Track them.") });
    call(&lead.daemon.core, &agent, "project_setup", with).await;
    until("it is over", || lead.daemon.core.changes_under_way() == 0).await;
    lead.rests(&thread.id).await;
    let gone = vec![Event::ThreadDeleted {
        thread_id: thread.id.clone(),
    }];
    lead.daemon.core.commit(gone).unwrap();
    let made = lead.newest().await;
    assert_eq!(lead.undoes(&made, true).await, Ok(None));
    assert!(lead.context().await.skills.is_empty());
}
