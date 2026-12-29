// Changed for Aere Agents: new here.
//! Which agents and models a project's chats run on.

use super::*;
use loft_protocol::project_models::Seat;
use loft_protocol::{ItemId, ProjectDefaults};

fn offers(models: &[(&str, &str, &str)]) -> Vec<ModelInfo> {
    let model = |(id, name, line): &(&str, &str, &str)| ModelInfo {
        id: (*id).to_owned(),
        display_name: (*name).to_owned(),
        description: Some((*line).to_owned()),
        ..ModelInfo::default()
    };
    models.iter().map(model).collect()
}

/// Two agents that have a bigger and a smaller model each.
fn machine() -> Machine {
    let machine = Machine::new(rest, rest);
    let lead = [
        ("opus", "Opus 5.6", "For complex work"),
        ("sonnet", "Sonnet 5.6", "Most efficient"),
        ("haiku", "Haiku 5.5", "Fastest for quick answers"),
    ];
    let hand = [
        ("sol", "GPT-6.2-Sol", "Go-to model"),
        ("terra", "GPT-6.1 Terra", "Efficient model"),
    ];
    crate::lock(&machine.log).offers = [(LEAD, offers(&lead)), (HAND, offers(&hand))].into();
    machine
}

fn id(agent: &str) -> HarnessId {
    HarnessId(agent.into())
}

impl Lead {
    fn defaults(&self) -> ProjectDefaults {
        self.daemon.core.project(&self.project).unwrap().defaults
    }

    async fn picks(&self, seat: Seat, agent: &str, model: Option<&str>) {
        let mut defaults = self.defaults();
        let model = model.map(str::to_owned);
        defaults.pick(seat, &id(agent), model, Some(&id(LEAD)));
        let set = Request::SetProjectDefaults {
            project_id: self.project.clone(),
            defaults,
        };
        self.daemon.core.handle(set).await.unwrap();
    }

    async fn picks_in(&self, chat: &ThreadId, model: Option<&str>) {
        let set = Request::SetModel {
            thread_id: chat.clone(),
            model: model.map(str::to_owned),
            agent: None,
        };
        self.daemon.core.handle(set).await.unwrap();
    }

    fn chat_of(&self, chat: &ThreadId) -> Thread {
        self.daemon.core.load_thread(chat).unwrap()
    }

    /// The coordinator starts a thread: the agent and the model of it.
    async fn begins(&self, agent: Option<&str>) -> (String, Option<String>) {
        let mut start = json!({ "task": "look", "pass_on": "none" });
        if let Some(agent) = agent {
            start["agent"] = json!(agent);
        }
        let started = self.call("start_thread", start).await;
        assert!(!started.is_error, "{}", started.text);
        let thread = newest_thread(&self.daemon.core, &self.project);
        let ran_on = crate::lock(&self.machine.log).ran_on.last().cloned();
        let (agent, model) = ran_on.unwrap();
        assert_eq!((agent, &model), (thread.harness.as_str(), &thread.model));
        (agent.to_owned(), model)
    }
}

fn on(agent: &str, model: &str) -> (String, Option<String>) {
    (agent.to_owned(), Some(model.to_owned()))
}

#[tokio::test]
async fn the_biggest_coordinates_and_a_smaller_one_does_the_work() {
    let lead = Lead::on(machine()).await;
    lead.person_writes("Begin").await;
    lead.rests(&lead.chat).await;
    let ran_on = crate::lock(&lead.machine.log).ran_on.clone();
    assert_eq!(ran_on, [(LEAD, Some("opus".into()))]);
    // The coordinator's own agent, until the person picks one.
    assert_eq!(lead.begins(None).await, on(LEAD, "sonnet"));
    assert_eq!(lead.begins(Some(HAND)).await, on(HAND, "terra"));
}

/// The person's pick is what every new thread runs on, whoever starts it.
#[tokio::test]
async fn a_pick_for_threads_is_what_new_ones_run_on() {
    let lead = Lead::on(machine()).await;
    lead.picks(Seat::Threads, HAND, Some("sol")).await;
    assert_eq!(lead.begins(None).await, on(HAND, "sol"));
    // Only when the person asked for another.
    assert_eq!(lead.begins(Some(LEAD)).await, on(LEAD, "sonnet"));
    let core = &lead.daemon.core;
    let create = Request::CreateThread {
        project_id: lead.project.clone(),
        harness: id(LEAD),
        title: None,
    };
    let Response::Thread { thread } = core.handle(create).await.unwrap() else {
        panic!("a thread");
    };
    assert_eq!((thread.harness.0, thread.model), on(HAND, "sol"));
    // What was picked before still counts for that agent.
    lead.picks(Seat::Threads, LEAD, Some("haiku")).await;
    assert_eq!(lead.begins(None).await, on(LEAD, "haiku"));
    assert_eq!(lead.begins(Some(HAND)).await, on(HAND, "sol"));
    // The coordinator's is another setting.
    assert_eq!(
        lead.chat_of(&lead.chat).model.as_deref().unwrap_or("opus"),
        "opus"
    );
    assert_eq!(lead.chat_of(&lead.chat).harness.as_str(), LEAD);
}

#[tokio::test]
async fn a_picked_agent_that_is_gone_is_never_replaced() {
    let lead = Lead::on(machine()).await;
    lead.picks(Seat::Threads, HarnessId::OPENCODE, None).await;
    let said = "OpenCode is this project's agent for threads, and it isn't set up on this computer. \
                Don't use another one: ask the person.";
    let start = json!({ "task": "look", "pass_on": "none" });
    let plan = json!({ "threads": [{ "task": "look" }] });
    for (tool, given) in [("start_thread", start), ("propose_threads", plan)] {
        let answer = lead.call(tool, given).await;
        assert!(answer.is_error && answer.text == said, "{}", answer.text);
    }
    let create = Request::CreateThread {
        project_id: lead.project.clone(),
        harness: id(LEAD),
        title: None,
    };
    lead.daemon.core.handle(create).await.unwrap_err();
    assert!(lead.threads().is_empty());
}

/// A plan's card keeps the agent it shows.
#[tokio::test]
async fn a_plan_keeps_the_agent_it_shows() {
    let lead = Lead::on(machine()).await;
    lead.picks(Seat::Threads, HAND, None).await;
    let plan = json!({ "threads": [{ "task": "look" }, { "agent": LEAD, "task": "look" }] });
    let proposed = lead.call("propose_threads", plan).await;
    assert!(!proposed.is_error, "{}", proposed.text);
    lead.picks(Seat::Threads, LEAD, None).await;
    let core = &lead.daemon.core;
    let items = core.with_store(|s| s.items(&lead.chat)).unwrap();
    let is_plan = |item: &&loft_protocol::Item| crate::projects::plan_on(&item.body).is_some();
    let card: ItemId = items.iter().find(is_plan).unwrap().id.clone();
    let start = Request::StartPlanned {
        project_id: lead.project.clone(),
        card,
        step: None,
    };
    core.handle(start).await.unwrap();
    let threads = lead.threads().into_iter();
    let ran: Vec<_> = threads.map(|t| (t.harness.0, t.model)).collect();
    assert_eq!(ran, [on(HAND, "terra"), on(LEAD, "sonnet")]);
}

/// The coordinator's own menu is the project's setting, and the other way
/// round. It takes a change at once.
#[tokio::test]
async fn the_coordinators_model_is_the_projects() {
    let lead = Lead::on(machine()).await;
    lead.person_writes("Begin").await;
    lead.rests(&lead.chat).await;
    let last = || crate::lock(&lead.machine.log).ran_on.last().cloned();
    let haiku = Some("haiku".to_owned());

    lead.picks(Seat::Coordinator, LEAD, Some("haiku")).await;
    assert_eq!(lead.chat_of(&lead.chat).model, haiku);
    until("it is told", || last() == Some((LEAD, haiku.clone()))).await;

    lead.picks_in(&lead.chat, None).await;
    assert!(lead.defaults().is_empty());
    let opus = Some("opus".to_owned());
    assert_eq!(lead.chat_of(&lead.chat).model, opus);
    until("it is told", || last() == Some((LEAD, opus.clone()))).await;

    lead.picks_in(&lead.chat, Some("sonnet")).await;
    let picked = lead.defaults();
    assert_eq!(picked.picked(Seat::Coordinator, &id(LEAD)), Some("sonnet"));
    assert_eq!(picked.picked(Seat::Threads, &id(LEAD)), None);
    assert!(!lead.chat_of(&lead.chat).own_model);

    // With another agent, its own.
    let set = Request::SetThreadHarness {
        thread_id: lead.chat.clone(),
        harness: id(HAND),
        model: Some("terra".into()),
        effort: None,
    };
    lead.daemon.core.handle(set).await.unwrap();
    let picked = lead.defaults();
    assert_eq!(picked.picked(Seat::Coordinator, &id(HAND)), Some("terra"));
    assert_eq!(picked.picked(Seat::Coordinator, &id(LEAD)), Some("sonnet"));
}

/// A thread takes the project's model whenever its agent starts, unless one
/// was picked in the thread itself.
#[tokio::test]
async fn a_thread_follows_the_project_until_it_has_a_model_of_its_own() {
    let lead = Lead::on(machine()).await;
    lead.begins(Some(HAND)).await;
    lead.begins(Some(HAND)).await;
    let [follows, own] = [0, 1].map(|at| lead.threads()[at].id.clone());
    lead.rests(&follows).await;
    lead.rests(&own).await;
    lead.picks_in(&own, Some("sol")).await;
    assert!(lead.chat_of(&own).own_model);
    assert!(lead.defaults().is_empty());
    let hand = crate::lock(&lead.machine.log).offers.remove(HAND).unwrap();
    // A newer one of the smaller kind.
    let newer = offers(&[("terra-7", "GPT-7 Terra", "Efficient model")]);
    let all = [newer, hand].concat();
    crate::lock(&lead.machine.log).offers.insert(HAND, all);

    let Lead {
        daemon, machine, ..
    } = lead;
    drop(daemon);
    let daemon = machine.start(None);
    for (chat, model) in [(&follows, "terra-7"), (&own, "sol")] {
        crate::lock(&machine.log).ran_on.clear();
        daemon.write(chat, &format!("Go on with {model}")).await;
        let ran_on = || crate::lock(&machine.log).ran_on.first().cloned();
        until("it runs", || ran_on().is_some()).await;
        assert_eq!(ran_on(), Some((HAND, Some(model.to_owned()))));
    }
    // "Same as the project's threads."
    let back = Request::SetModel {
        thread_id: own.clone(),
        model: None,
        agent: None,
    };
    daemon.core.handle(back).await.unwrap();
    let own = daemon.core.load_thread(&own).unwrap();
    assert_eq!(
        (own.model.as_deref(), own.own_model),
        (Some("terra-7"), false)
    );
}
