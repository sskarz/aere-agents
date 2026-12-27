// Added for Aere Agents.
//! What a coordinator proposes and the person starts, what a thread says it
//! is at, what was said before another agent went on, and Aere's skills.

use super::*;
use loft_protocol::{ErrorCode, ForkKind, ItemId, StartedBy, ThreadRole};

const TITLES: [&str; 3] = ["The roof", "The walls", "The floor"];

fn planned(titles: &[&str]) -> Value {
    let one = |title: &&str| json!({ "agent": HAND, "title": title, "task": task(title) });
    json!({ "threads": titles.iter().map(one).collect::<Vec<_>>() })
}

fn task(title: &str) -> String {
    format!("Look at {title}.")
}

impl Lead {
    async fn proposes(&self, titles: &[&str]) -> ItemId {
        let proposed = self.call("propose_threads", planned(titles)).await;
        assert!(!proposed.is_error, "{}", proposed.text);
        plan(self.daemon.core.as_ref(), &self.chat).unwrap().0
    }

    async fn starts(&self, card: &ItemId, step: Option<usize>) -> Result<(), ErrorCode> {
        let started = start(&self.daemon.core, &self.project, card, step).await;
        started.map_err(|err| err.code)
    }

    /// Which steps have a thread.
    fn started(&self) -> Vec<Option<String>> {
        let (_, steps) = plan(&self.daemon.core, &self.chat).unwrap();
        steps.into_iter().map(|step| step.started).collect()
    }
}

/// The newest one.
fn plan(core: &Core, chat: &ThreadId) -> Option<(ItemId, Vec<aere_wire::PlanStep>)> {
    let items = core.with_store(|s| s.items(chat)).unwrap();
    let mut plans = items
        .iter()
        .rev()
        .filter_map(|item| Some((item.id.clone(), crate::projects::plan_on(&item.body)?)));
    plans.next()
}

async fn start(
    core: &Arc<Core>,
    project: &ProjectId,
    card: &ItemId,
    step: Option<usize>,
) -> Result<(), loft_protocol::ErrorBody> {
    let start = Request::StartPlanned {
        project_id: project.clone(),
        card: card.clone(),
        step,
    };
    core.handle(start).await.map(|_| ())
}

// MARK: Plans

/// Nothing starts before the person presses it, and nothing starts twice.
#[tokio::test]
async fn a_plan_waits_for_the_person() {
    let lead = Lead::new(rest).await;
    let card = lead.proposes(&TITLES).await;
    assert!(lead.threads().is_empty());
    assert_eq!(
        lead.cards(),
        ["Proposed threads: The roof; The walls; The floor"]
    );

    lead.starts(&card, Some(1)).await.unwrap();
    let thread = lead.threads().remove(0);
    assert_eq!(thread.title, "The walls");
    let by = StartedBy::Plan;
    assert!(
        matches!(&thread.role, Some(ThreadRole::Thread { started_by, .. }) if *started_by == by)
    );
    assert_eq!(lead.started(), [None, Some("t1".into()), None]);
    assert_eq!(
        lead.cards(),
        ["Proposed threads: The roof; The walls (started as t1); The floor"]
    );
    until("it has its task", || {
        !delivered(&lead.daemon.core, &thread.id).is_empty()
    })
    .await;
    // The words are still the coordinator's.
    assert_eq!(
        delivered(&lead.daemon.core, &thread.id),
        [(task("The walls"), Some(MessageFrom::Coordinator))]
    );
    let listed = lead.call("list_threads", json!({})).await.text;
    assert!(
        listed.contains("started by the person from your plan"),
        "{listed}"
    );

    assert_eq!(lead.starts(&card, Some(1)).await, Err(ErrorCode::Conflict));
    lead.starts(&card, None).await.unwrap();
    assert_eq!(lead.starts(&card, None).await, Err(ErrorCode::Conflict));
    let mut titles: Vec<_> = lead.threads().into_iter().map(|t| t.title).collect();
    titles.sort();
    assert_eq!(titles, ["The floor", "The roof", "The walls"]);
    assert!(lead.started().iter().all(Option::is_some));
}

#[tokio::test]
async fn only_a_plan_of_that_project_is_started() {
    let lead = Lead::new(rest).await;
    let card = lead.proposes(&TITLES[..1]).await;
    lead.person_writes("Begin.").await;
    let items = lead.daemon.core.with_store(|s| s.items(&lead.chat));
    let words = items.unwrap().into_iter().find(|item| item.id != card);
    let not_there = Err(ErrorCode::NotFound);
    assert_eq!(lead.starts(&words.unwrap().id, None).await, not_there);
    assert_eq!(lead.starts(&ItemId::new(), None).await, not_there);
    let after = lead.starts(&card, Some(1)).await;
    assert_eq!(after, Err(ErrorCode::BadRequest));

    let other = rules::other_project(&lead, "Site").await;
    let core = &lead.daemon.core;
    let theirs = start(core, &other, &card, None).await;
    assert_eq!(theirs.map_err(|err| err.code), not_there);
    coordinator_of(core, &other, LEAD).await;
    let theirs = start(core, &other, &card, None).await;
    assert_eq!(theirs.map_err(|err| err.code), not_there);
    assert_eq!(lead.started(), [None]);
}

/// The person presses twice, or there and on the phone.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_plan_pressed_at_once_starts_each_once() {
    let lead = Arc::new(Lead::new(rest).await);
    let card = lead.proposes(&TITLES).await;
    let mut presses = tokio::task::JoinSet::new();
    for nth in 0..8 {
        let (lead, card) = (lead.clone(), card.clone());
        let step = (nth % 2 == 1).then_some(nth % 3);
        presses.spawn(async move { lead.starts(&card, step).await });
    }
    for pressed in presses.join_all().await {
        assert!(matches!(pressed, Ok(()) | Err(ErrorCode::Conflict)));
    }
    let threads = lead.threads();
    assert_eq!(threads.len(), 3);
    for (title, started) in TITLES.iter().zip(lead.started()) {
        let its = threads.iter().find(|t| t.title == *title).unwrap();
        assert_eq!(started, Some(format!("t{}", its.number().unwrap())));
    }
}

/// Pressing Start gives a plan's thread no more than the coordinator that
/// wrote it has, nor more threads.
#[tokio::test]
async fn a_plan_gets_no_more_than_its_coordinator() {
    let lead = Lead::new(toil).await;
    lead.mode(&lead.chat, PermissionMode::ReadOnly).await;
    let card = lead.proposes(&TITLES).await;
    lead.starts(&card, Some(0)).await.unwrap();
    let mode = lead.threads()[0].permission_mode;
    assert_eq!(mode, Some(PermissionMode::ReadOnly));

    for nth in 0..4 {
        assert!(!lead.start(&format!("Part {nth}")).await.is_error);
    }
    // One place for two.
    let full = start(&lead.daemon.core, &lead.project, &card, None).await;
    let full = full.unwrap_err();
    assert_eq!(full.code, ErrorCode::Conflict);
    assert!(full.message.contains("Resolve one first"), "{full:?}");
    assert_eq!(lead.threads().len(), 6);
    let started = lead.started();
    assert_eq!(started.iter().filter(|one| one.is_some()).count(), 2);
}

/// What can't begin can be pressed again.
#[tokio::test]
async fn a_step_that_doesnt_begin_is_there_again() {
    let lead = Lead::new(rest).await;
    let card = lead.proposes(&TITLES).await;
    lead.starts(&card, Some(0)).await.unwrap();
    crate::lock(&lead.machine.log).is_broken = true;
    lead.starts(&card, None).await.unwrap_err();
    assert_eq!(lead.threads().len(), 1);
    assert_eq!(lead.started(), [Some("t1".into()), None, None]);
    crate::lock(&lead.machine.log).is_broken = false;
    lead.starts(&card, None).await.unwrap();
    assert!(lead.started().iter().all(Option::is_some));
    assert_eq!(lead.threads().len(), 3);
}

#[tokio::test]
async fn an_agent_that_isnt_there_is_not_proposed() {
    let lead = Lead::new(rest).await;
    let mut both = planned(&TITLES[..2]);
    both["threads"][1]["agent"] = json!("opencode");
    let proposed = lead.call("propose_threads", both).await;
    assert!(proposed.is_error && proposed.text.contains("opencode"));
    assert!(lead.cards().is_empty());

    // It went since.
    let card = lead.proposes(&TITLES[..1]).await;
    std::fs::remove_file(lead.machine.path("agent")).unwrap();
    let gone = start(&lead.daemon.core, &lead.project, &card, None).await;
    assert_eq!(gone.unwrap_err().code, ErrorCode::Harness);
    assert_eq!(lead.started(), [None]);
    assert!(lead.threads().is_empty());
}

/// Killed at every point: each step has its thread, or can be started still.
#[test]
fn a_plan_is_started_once_wherever_the_daemon_is_killed() {
    async fn run(kill: Option<usize>) -> usize {
        let machine = Machine::new(rest, rest);
        let daemon = machine.start(None);
        let (project, chat) = daemon.open(&machine.path("work")).await.unwrap();
        let (_key, agent) = crate::tests::agent_of(&daemon.core, &chat);
        let proposed = call(&daemon.core, &agent, "propose_threads", planned(&TITLES)).await;
        assert!(!proposed.is_error, "{}", proposed.text);
        let (card, _) = plan(&daemon.core, &chat).unwrap();
        drop(daemon);

        let daemon = machine.start(kill);
        // (Nobody hears how it went.)
        let _ = start(&daemon.core, &project, &card, Some(1)).await;
        let _ = start(&daemon.core, &project, &card, None).await;
        let writes = daemon.life.writes();
        daemon.life.ends_after(0);
        drop(daemon);

        let daemon = machine.start(None);
        let core = &daemon.core;
        let (_, steps) = plan(core, &chat).unwrap();
        let threads = threads_of(core, &project);
        let named = steps.iter().filter_map(|step| step.started.clone());
        let mut named: Vec<_> = named.collect();
        named.sort();
        let there = threads.iter().map(|t| format!("t{}", t.number().unwrap()));
        assert_eq!(named, there.collect::<Vec<_>>());

        let again = start(core, &project, &card, None).await;
        assert_eq!(again.is_err(), named.len() == TITLES.len());
        until("each has its task", || {
            let threads = threads_of(core, &project);
            threads.len() == 3 && threads.iter().all(|t| is_free(core, &t.id))
        })
        .await;
        for thread in threads_of(core, &project) {
            let told = delivered(core, &thread.id);
            let times = told.iter().filter(|(text, _)| *text == task(&thread.title));
            assert_eq!(times.count(), 1, "{told:?}");
        }
        writes
    }
    let writes = alone(run(None));
    assert!(writes > 3, "{writes}");
    for kill in 0..=writes {
        alone(run(Some(kill)));
    }
}

// MARK: What a thread is at

#[tokio::test]
async fn a_thread_says_what_it_is_at() {
    let lead = Lead::new(toil).await;
    let thread = lead.thread("Look.").await;
    let core = &lead.daemon.core;
    let (_key, agent) = crate::tests::agent_of(core, &thread.id);
    let doing = || core.load_thread(&thread.id).unwrap().doing;
    assert_eq!(doing(), None);
    let before = core.load_thread(&thread.id).unwrap().updated_at_ms;
    let say = |text: &'static str| call(core, &agent, "update_status", json!({ "text": text }));
    let said = say("Reading\nthe tests").await;
    assert!(!said.is_error, "{}", said.text);
    assert_eq!(doing().unwrap().text, "Reading the tests");
    // The list isn't sorted anew for it.
    let after = core.load_thread(&thread.id).unwrap().updated_at_ms;
    assert_eq!(before, after);

    // Not every step.
    let soon = say("Writing").await;
    assert!(soon.text.starts_with("Kept the last"), "{}", soon.text);
    assert_eq!(doing().unwrap().text, "Reading the tests");

    let of_coordinator = lead.call("update_status", json!({ "text": "Hi" })).await;
    assert!(of_coordinator.is_error);
    let id = thread.id.clone();
    let lead = lead.again().await;
    let doing = lead.daemon.core.load_thread(&id).unwrap().doing;
    assert_eq!(doing.unwrap().text, "Reading the tests");
}

// MARK: What was said before

/// Says something that no other one says.
fn chat(_: &Working, message: String) -> Doing<'_> {
    Box::pin(async move { format!("Heard: {message}") })
}

impl Lead {
    async fn says(&self, chat: &ThreadId, text: &str) {
        self.daemon.write(chat, text).await;
        until("it answered", || {
            let items = self.daemon.core.with_store(|s| s.items(chat)).unwrap();
            // (What it is told with it may stand before.)
            let is_it = |body: &ItemBody| matches!(body, ItemBody::AssistantMessage { text: heard } if heard.ends_with(text));
            items.iter().any(|item| is_it(&item.body)) && is_free(&self.daemon.core, chat)
        })
        .await;
    }

    async fn goes_on_with(&self, chat: &ThreadId, agent: &str) {
        let switch = Request::SetThreadHarness {
            thread_id: chat.clone(),
            harness: HarnessId(agent.into()),
            model: None,
            effort: None,
        };
        self.daemon.core.handle(switch).await.unwrap();
    }

    async fn earlier(&self, chat: &ThreadId, what: Value) -> Answered {
        let (_key, agent) = crate::tests::agent_of(&self.daemon.core, chat);
        call(&self.daemon.core, &agent, "earlier_chat", what).await
    }

    async fn has_tool(&self, chat: &ThreadId, name: &str) -> bool {
        let (_key, agent) = crate::tests::agent_of(&self.daemon.core, chat);
        let tools = self
            .daemon
            .core
            .handle_agent(Request::AgentTools, &agent)
            .await;
        let Ok(Response::Json { value }) = tools else {
            panic!("{tools:?}")
        };
        let tools = value["tools"].as_array().unwrap();
        tools.iter().any(|tool| tool["name"] == name)
    }
}

/// Another agent went on in the same chat: it reads what it wasn't there for.
#[tokio::test]
async fn what_was_said_before_another_agent_went_on() {
    let lead = Lead::with(chat, chat).await;
    let id = &lead.thread("Paint the roof.").await.id;
    lead.says(id, "Take red.").await;
    assert!(!lead.has_tool(id, "earlier_chat").await);
    assert!(lead.earlier(id, json!({})).await.is_error);

    lead.goes_on_with(id, LEAD).await;
    lead.says(id, "Now the walls.").await;
    assert!(lead.has_tool(id, "earlier_chat").await);
    let all = lead.earlier(id, json!({})).await.text;
    for said in ["Paint the roof.", "Take red.", "Heard: Take red."] {
        assert!(all.contains(said), "{all}");
    }
    // That it was there for itself.
    assert!(!all.contains("Now the walls."), "{all}");
    let found = lead.earlier(id, json!({ "query": "red" })).await.text;
    assert!(found.contains("Take red.") && !found.contains("Paint the roof."));
    let one = lead.earlier(id, json!({ "message": 1 })).await.text;
    assert!(one.contains("Paint the roof.") && !one.contains("Take red."));
    let none = lead.earlier(id, json!({ "query": "green" })).await;
    assert!(!none.is_error && none.text.contains("No earlier message"));

    // Back again: the first agent wasn't there for the walls.
    lead.goes_on_with(id, HAND).await;
    lead.says(id, "And the floor.").await;
    let all = lead.earlier(id, json!({})).await.text;
    assert!(
        all.contains("Take red.") && all.contains("Now the walls."),
        "{all}"
    );
    assert!(!all.contains("And the floor."), "{all}");
}

/// A chat that was made from another one, for another agent.
#[tokio::test]
async fn what_was_said_in_the_chat_it_was_made_from() {
    let lead = Lead::with(chat, chat).await;
    let first = lead.thread("Paint the roof.").await.id;
    lead.says(&first, "Take red.").await;
    let fork = Request::ForkThread {
        thread_id: first.clone(),
        harness: Some(HarnessId(LEAD.into())),
        share_workspace: true,
        at_turn: None,
    };
    let Ok(Response::Forked { thread, .. }) = lead.daemon.core.handle(fork).await else {
        panic!()
    };
    let kind = thread.parent.as_ref().map(|parent| parent.kind);
    assert_eq!(kind, Some(ForkKind::Handoff));
    // What came after isn't its past.
    lead.says(&first, "Or green.").await;
    lead.says(&thread.id, "Go on.").await;
    let all = lead.earlier(&thread.id, json!({})).await.text;
    assert!(
        all.contains("Take red.") && all.contains("Paint the roof."),
        "{all}"
    );
    assert!(
        !all.contains("Or green.") && !all.contains("Go on."),
        "{all}"
    );

    let delete = Request::DeleteThread { thread_id: first };
    lead.daemon.core.handle(delete).await.unwrap();
    let gone = lead.earlier(&thread.id, json!({})).await;
    assert!(gone.is_error && gone.text.contains("deleted"));
}

// MARK: Skills

/// An agent finds them when it starts, in its own folder.
#[tokio::test]
async fn an_agent_has_aeres_skills_when_it_starts() {
    let mut machine = Machine::new(rest, rest);
    machine.skills_home = Some(machine.path("home"));
    let lead = Lead::on(machine).await;
    let there = |folder: &str, skill: &str| {
        let file = lead.machine.path("home").join(folder);
        file.join("skills").join(skill).join("SKILL.md").is_file()
    };
    lead.person_writes("Begin.").await;
    lead.thread("Look.").await;
    for folder in [".claude", ".agents"] {
        assert!(there(folder, "aere-projects"), "{folder}");
        assert!(there(folder, "aere-artifacts"), "{folder}");
        assert!(!there(folder, "aere-memory"), "{folder}");
    }
    let told = async |lead: &Lead| {
        let tools = Request::AgentTools;
        let tools = lead.daemon.core.handle_agent(tools, &lead.agent).await;
        let Ok(Response::Json { value }) = tools else {
            panic!("{tools:?}")
        };
        value["instructions"].as_str().unwrap().to_owned()
    };
    assert!(!told(&lead).await.contains("skill here"));

    // Aere puts none there: it doesn't send the agent looking for them.
    let without = Lead::new(rest).await;
    without.person_writes("Begin.").await;
    let told = told(&without).await;
    assert!(
        told.starts_with("(No aere-projects or aere-artifacts skill here.)"),
        "{told}"
    );
}
