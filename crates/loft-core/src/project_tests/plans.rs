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
        plan(&self.daemon.core, &self.chat).unwrap().0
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
        .filter_map(|item| Some((item.id.clone(), crate::projects::plan_on(&item.body)?.steps)));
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

/// Both saw a card on which nothing was started.
#[tokio::test]
async fn whoever_saw_an_old_card_starts_nothing_twice() {
    let lead = Lead::new(rest).await;
    let card = lead.proposes(&TITLES).await;
    let core = &lead.daemon.core;
    let me = core.load_thread(&lead.chat).unwrap();
    let project = core.project(&lead.project).unwrap();
    let seen = core.plan(&lead.chat, &card).unwrap();
    // The person gave it more since: what waits says what it had.
    lead.mode(&lead.chat, PermissionMode::FullAccess).await;
    let now = core.load_thread(&lead.chat).unwrap();
    let created = |at| core.create_planned(&project, &now, &seen, at, false);
    let thread = created(1).unwrap().unwrap();
    assert!(created(1).unwrap().is_none());
    assert_eq!(lead.threads().len(), 1);
    let waits = core.with_store(|s| s.queue(&thread.id)).unwrap();
    assert_eq!(waits[0].most, Some(crate::agent_limits::writer(&me)));
    assert!(created(0).unwrap().is_some());
    let started = lead.started();
    assert!(started[0].is_some() && started[2].is_none(), "{started:?}");
    assert_eq!(started[1], Some("t1".into()));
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
    assert_eq!(full.code, ErrorCode::Unsupported);
    assert!(full.message.contains("Resolve one first"), "{full:?}");
    assert_eq!(lead.threads().len(), 6);
    let started = lead.started();
    assert_eq!(started.iter().filter(|one| one.is_some()).count(), 2);
}

/// Nor more than it had when it wrote it: the person gave it more for
/// something else.
#[tokio::test]
async fn a_plan_keeps_to_the_rights_it_was_written_with() {
    let lead = Lead::new(rest).await;
    lead.mode(&lead.chat, PermissionMode::ReadOnly).await;
    let card = lead.proposes(&TITLES).await;
    lead.mode(&lead.chat, PermissionMode::FullAccess).await;
    lead.starts(&card, Some(0)).await.unwrap();
    let thread = lead.threads().remove(0);
    assert_eq!(thread.permission_mode, Some(PermissionMode::ReadOnly));

    // Left to the agent it may do anything, which nobody said it might.
    let lead = Lead::new(rest).await;
    lead.mode(&lead.chat, PermissionMode::AskAll).await;
    let mut steps = planned(&TITLES[..2]);
    steps["threads"][1]["agent"] = json!(LEAD);
    let proposed = lead.call("propose_threads", steps).await;
    assert!(!proposed.is_error, "{}", proposed.text);
    let (card, _) = plan(&lead.daemon.core, &lead.chat).unwrap();
    let unset = Request::SetPermissionMode {
        thread_id: lead.chat.clone(),
        mode: None,
        id: None,
        agent: None,
    };
    lead.daemon.core.handle(unset).await.unwrap();
    lead.starts(&card, None).await.unwrap();
    for thread in lead.threads() {
        assert_eq!(thread.permission_mode, Some(PermissionMode::AskAll));
        until("it gets its task", || {
            !delivered(&lead.daemon.core, &thread.id).is_empty()
        })
        .await;
    }

    // Less than then is less.
    let lead = Lead::new(rest).await;
    lead.mode(&lead.chat, PermissionMode::Auto).await;
    let card = lead.proposes(&TITLES[..1]).await;
    lead.mode(&lead.chat, PermissionMode::ReadOnly).await;
    lead.starts(&card, None).await.unwrap();
    let thread = lead.threads().remove(0);
    assert_eq!(thread.permission_mode, Some(PermissionMode::ReadOnly));
}

/// The person isn't left with cards without end.
#[tokio::test]
async fn so_many_plans_and_no_more() {
    let lead = Lead::new(rest).await;
    for _ in 0..3 {
        lead.proposes(&TITLES).await;
    }
    let more = lead.call("propose_threads", planned(&TITLES)).await;
    assert!(
        more.is_error && more.text.contains("3 plans"),
        "{}",
        more.text
    );
    assert_eq!(lead.cards().len(), 3);
    lead.person_writes("Another one.").await;
    let mut card = lead.proposes(&TITLES[..1]).await;
    for _ in 0..2 {
        card = lead.proposes(&TITLES[..1]).await;
    }
    // One that is started doesn't wait any more.
    let more = lead.call("propose_threads", planned(&TITLES)).await;
    assert!(more.is_error);
    lead.starts(&card, None).await.unwrap();
    lead.proposes(&TITLES).await;
}

/// Neither on the card nor in what the thread gets.
#[tokio::test]
async fn a_plan_names_no_chat_for_the_person() {
    use loft_protocol::thread_ref::{CLOSE, ID, OPEN, ids};
    let lead = Lead::new(rest).await;
    let named = format!("Look at {OPEN}Taxes{ID}0193{CLOSE}");
    let one = json!({ "agent": HAND, "title": named, "task": named });
    let proposed = lead
        .call("propose_threads", json!({ "threads": [one] }))
        .await;
    assert!(!proposed.is_error, "{}", proposed.text);
    let (card, steps) = plan(&lead.daemon.core, &lead.chat).unwrap();
    assert_eq!(
        ids(&steps[0].title).count() + ids(&steps[0].task).count(),
        0
    );
    lead.starts(&card, None).await.unwrap();
    assert_eq!(ids(&lead.threads().remove(0).title).count(), 0);
}

/// Where each has a copy of its own a plan's thread has one too, and a command
/// of the project's is asked about, as with any thread an agent started.
#[tokio::test]
async fn a_plans_thread_has_its_own_copy_and_asks_about_the_setup() {
    let machine = Machine::new(rest, rest);
    let work = machine.path("work");
    std::fs::create_dir_all(work.join(".agentloft")).unwrap();
    let setup = "[worktree]\nsetup = \"echo > ran.txt\"\n";
    std::fs::write(work.join(".agentloft/config.toml"), setup).unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["add", "."],
        &["-c", "commit.gpgsign=false", "commit", "-qm", "setup"],
    ] {
        crate::tests::git(&work, args);
    }
    let lead = Lead::on(machine).await;
    let apart = Request::SetProjectDefaults {
        project_id: lead.project.clone(),
        defaults: loft_protocol::ProjectDefaults {
            worktree: Some(true),
            ..Default::default()
        },
    };
    lead.daemon.core.handle(apart).await.unwrap();
    let card = lead.proposes(&TITLES[..1]).await;
    let core = lead.daemon.core.clone();
    let (project, of) = (lead.project.clone(), card.clone());
    let started = tokio::spawn(async move { start(&core, &project, &of, None).await });
    until("it asks", || {
        let threads = lead.threads();
        threads
            .first()
            .is_some_and(|t| t.status == ThreadStatus::WaitingApproval)
    })
    .await;
    let thread = lead.threads().remove(0);
    let copy = Path::new(&thread.cwd);
    assert!(copy.join(".agentloft").is_dir() && copy != work, "{copy:?}");
    assert!(!copy.join("ran.txt").exists());
    started.await.unwrap().unwrap();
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
    async fn run(kill: Option<usize>, is_broken: bool) -> usize {
        let machine = Machine::new(rest, rest);
        let daemon = machine.start(None);
        let (project, chat) = daemon.open(&machine.path("work")).await.unwrap();
        let (_key, agent) = crate::tests::agent_of(&daemon.core, &chat);
        let proposed = call(&daemon.core, &agent, "propose_threads", planned(&TITLES)).await;
        assert!(!proposed.is_error, "{}", proposed.text);
        let (card, _) = plan(&daemon.core, &chat).unwrap();
        daemon.life.ends_after(0);
        drop(daemon);

        crate::lock(&machine.log).is_broken = is_broken;
        let daemon = machine.start(kill);
        // (Nobody hears how it went.)
        let _ = start(&daemon.core, &project, &card, Some(1)).await;
        let _ = start(&daemon.core, &project, &card, None).await;
        let writes = daemon.life.writes();
        daemon.life.ends_after(0);
        drop(daemon);

        crate::lock(&machine.log).is_broken = false;
        let daemon = machine.start(None);
        let core = &daemon.core;
        let threads_of = |core: &Core, project: &ProjectId| {
            let mut threads = threads_of(core, project);
            threads.retain(|t| t.status != ThreadStatus::Archived);
            threads
        };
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
    // Also when the agents' programs don't start: a step whose thread is put
    // away again is free.
    for is_broken in [false, true] {
        let writes = alone(run(None, is_broken));
        assert!(writes > 3, "{writes}");
        for kill in 0..=writes {
            alone(run(Some(kill), is_broken));
        }
    }
}

// MARK: What a thread is at

#[tokio::test]
async fn a_thread_says_what_it_is_at() {
    let lead = Lead::new(rest).await;
    let thread = lead.thread("Look.").await;
    lead.rests(&thread.id).await;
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

    // Not every step. (Two within ten seconds, also on a slow day.)
    let mut soon = say("Writing").await;
    for _ in 0..5 {
        if !soon.text.starts_with("Kept the last") {
            soon = say("Writing").await;
        }
    }
    assert!(soon.text.starts_with("Kept the last"), "{}", soon.text);

    let of_coordinator = lead.call("update_status", json!({ "text": "Hi" })).await;
    assert!(of_coordinator.is_error);
    // It was about what it did then.
    lead.daemon.write(&thread.id, "Now this.").await;
    assert_eq!(doing(), None);
}

// MARK: What was said before

/// Says something that no other one says.
fn chat(_: &Working, message: String) -> Doing<'_> {
    Box::pin(async move {
        match message.ends_with("/clear and break") {
            true => FAILS.to_owned(),
            false => format!("Heard: {message}"),
        }
    })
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

    /// A chat of `agent`'s that is made from this one, as it was after its
    /// turn `at`.
    async fn forks(&self, chat: &ThreadId, agent: &str, at: Option<usize>) -> ThreadId {
        let turns = self.daemon.core.with_store(|s| s.turns(chat)).unwrap();
        let fork = Request::ForkThread {
            thread_id: chat.clone(),
            harness: Some(HarnessId(agent.into())),
            share_workspace: true,
            at_turn: at.map(|at| turns[at].id.clone()),
        };
        match self.daemon.core.handle(fork).await.unwrap() {
            Response::Forked { thread, .. } => thread.id,
            other => panic!("{other:?}"),
        }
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
    assert!(all.contains("Codex") && !all.contains("Claude"), "{all}");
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

/// A command of the agent's own goes to it without what was before.
#[tokio::test]
async fn what_was_said_before_a_command_was_the_first() {
    let lead = Lead::with(chat, chat).await;
    let id = &lead.thread("Paint the roof.").await.id;
    lead.says(id, "Take red.").await;
    lead.goes_on_with(id, LEAD).await;
    lead.says(id, "/paint").await;
    let all = lead.earlier(id, json!({})).await.text;
    assert!(
        all.contains("Take red.") && !all.contains("/paint"),
        "{all}"
    );
    lead.says(id, "Now the walls.").await;
    let all = lead.earlier(id, json!({})).await.text;
    assert!(
        all.contains("Take red.") && !all.contains("/paint"),
        "{all}"
    );
}

/// The person had it forgotten.
#[tokio::test]
async fn nothing_from_before_a_clear() {
    let lead = Lead::with(chat, chat).await;
    let id = &lead.thread("Paint the roof.").await.id;
    lead.says(id, "/clear").await;
    lead.says(id, "Take red.").await;
    // One that didn't work.
    lead.daemon.write(id, "/clear and break").await;
    until("it broke", || {
        let turns = lead.daemon.core.with_store(|s| s.turns(id)).unwrap();
        turns.last().is_some_and(|t| t.status == TurnStatus::Failed)
    })
    .await;
    lead.goes_on_with(id, LEAD).await;
    lead.says(id, "Go on.").await;
    let all = lead.earlier(id, json!({})).await.text;
    assert!(all.contains("Take red."), "{all}");
    assert!(!all.contains("Paint the roof."), "{all}");
    // Nor in a chat that is made from this one.
    let fork = lead.forks(id, HAND, None).await;
    lead.says(&fork, "Go on there.").await;
    let all = lead.earlier(&fork, json!({})).await.text;
    assert!(all.contains("Take red."), "{all}");
    assert!(!all.contains("Paint the roof."), "{all}");
    lead.says(&fork, "Take blue.").await;
    lead.says(&fork, "/clear").await;
    lead.goes_on_with(&fork, LEAD).await;
    lead.says(&fork, "And there.").await;
    assert!(lead.earlier(&fork, json!({})).await.is_error);

    // (Another text: a test's person says nothing twice.)
    lead.says(id, "/clear it").await;
    lead.says(id, "Take green.").await;
    assert!(lead.earlier(id, json!({})).await.is_error);
}

/// A fork that its agent has whole: what another one did before is in none
/// of its sessions, and of another project's chat it hears nothing.
#[tokio::test]
async fn what_was_said_before_in_the_chat_a_fork_was_made_from() {
    let lead = Lead::with(chat, chat).await;
    let first = lead.thread("Paint the roof.").await.id;
    lead.says(&first, "Take red.").await;
    lead.goes_on_with(&first, LEAD).await;
    lead.says(&first, "Now the walls.").await;
    let fork = Request::ForkThread {
        thread_id: first.clone(),
        harness: None,
        share_workspace: true,
        at_turn: None,
    };
    let core = &lead.daemon.core;
    let Ok(Response::Forked { mut thread, .. }) = core.handle(fork).await else {
        panic!()
    };
    // (The stand-ins can't fork by themselves.)
    let made = |thread: &Thread| {
        let thread = thread.clone();
        core.commit(vec![loft_protocol::Event::ThreadUpdated { thread }])
            .unwrap();
    };
    thread.parent.as_mut().unwrap().kind = ForkKind::Native;
    made(&thread);
    assert!(lead.has_tool(&thread.id, "earlier_chat").await);
    let all = lead.earlier(&thread.id, json!({})).await.text;
    assert!(
        all.contains("Take red.") && !all.contains("Now the walls."),
        "{all}"
    );

    // Another one goes on in the fork: it has none of it.
    lead.goes_on_with(&thread.id, HAND).await;
    lead.says(&thread.id, "Go on.").await;
    let all = lead.earlier(&thread.id, json!({})).await.text;
    assert!(
        all.contains("Take red.") && all.contains("Now the walls."),
        "{all}"
    );

    // One that an agent started doesn't go on from who started it.
    let mut thread = core.load_thread(&thread.id).unwrap();
    thread.harness_sessions.clear();
    thread.parent.as_mut().unwrap().kind = ForkKind::Spawned;
    made(&thread);
    assert!(!lead.has_tool(&thread.id, "earlier_chat").await);
    thread.parent.as_mut().unwrap().kind = ForkKind::Handoff;
    thread.project_id = rules::other_project(&lead, "Site").await;
    made(&thread);
    let theirs = lead.earlier(&thread.id, json!({})).await;
    assert!(theirs.is_error, "{}", theirs.text);
    thread.parent.as_mut().unwrap().kind = ForkKind::Native;
    made(&thread);
    assert!(!lead.has_tool(&thread.id, "earlier_chat").await);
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

    // From where the person pressed it.
    let fork = lead.forks(&first, LEAD, Some(0)).await;
    lead.says(&fork, "Go on there.").await;
    let all = lead.earlier(&fork, json!({})).await.text;
    assert!(all.contains("Paint the roof.") && !all.contains("Take red."));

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
    let of = |folder: &str| machine.path("home").join(folder).join("skills");
    crate::lock(&machine.log).looks_for = vec![of(".claude").join("aere-projects/SKILL.md")];
    let lead = Lead::on(machine).await;
    let there = |folder: &str, skill: &str| {
        let file = lead.machine.path("home").join(folder);
        file.join("skills").join(skill).join("SKILL.md").is_file()
    };
    lead.person_writes("Begin.").await;
    assert_eq!(crate::lock(&lead.machine.log).found, [true]);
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
    // One that is gone is put there again.
    std::fs::remove_dir_all(lead.machine.path("home/.claude")).unwrap();
    assert!(!told(&lead).await.contains("skill here"));
    assert!(there(".claude", "aere-projects"));
    // A chat outside projects has the one about its memory instead.
    std::fs::remove_dir_all(lead.machine.path("home/.claude")).unwrap();
    let chat = notes::new_chat(&lead.daemon.core).await;
    let its = chat.tools().await["instructions"].to_string();
    assert!(!its.contains("skill here"), "{its}");
    assert!(there(".claude", "aere-memory") && !there(".claude", "aere-projects"));

    // Aere puts none there: it doesn't send the agent looking for them.
    let without = Lead::new(rest).await;
    without.person_writes("Begin.").await;
    let told = told(&without).await;
    assert!(
        told.starts_with("(No aere-projects or aere-artifacts skill here.)"),
        "{told}"
    );
}
