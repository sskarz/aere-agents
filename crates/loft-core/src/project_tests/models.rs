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
pub(super) fn machine() -> Machine {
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
    pub(super) fn defaults(&self) -> ProjectDefaults {
        self.daemon.core.project(&self.project).unwrap().defaults
    }

    pub(super) async fn picks(&self, seat: Seat, agent: &str, model: Option<&str>) {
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
        let before = crate::lock(&self.machine.log).ran_on.len();
        let started = self.call("start_thread", start).await;
        assert!(!started.is_error, "{}", started.text);
        let thread = newest_thread(&self.daemon.core, &self.project);
        // (The coordinator's own may have started again since.)
        let ran_on = crate::lock(&self.machine.log).ran_on.clone();
        let its = |(agent, model): &(&str, Option<String>)| {
            *agent == thread.harness.as_str() && *model == thread.model
        };
        assert!(ran_on[before..].iter().any(its), "{ran_on:?}, {thread:?}");
        (thread.harness.0, thread.model)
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

/// It isn't given the threads' model, with the same agent or another.
#[tokio::test]
async fn the_threads_model_is_not_the_coordinators() {
    let lead = Lead::on(machine()).await;
    lead.picks(Seat::Threads, LEAD, Some("haiku")).await;
    lead.picks(Seat::Threads, HAND, Some("terra")).await;
    lead.person_writes("Begin").await;
    lead.rests(&lead.chat).await;
    let ran_on = crate::lock(&lead.machine.log).ran_on.clone();
    assert_eq!(ran_on, [(LEAD, Some("opus".into()))]);
    let set = Request::SetThreadHarness {
        thread_id: lead.chat.clone(),
        harness: id(HAND),
        model: None,
        effort: None,
    };
    lead.daemon.core.handle(set).await.unwrap();
    lead.person_writes("Go on").await;
    lead.rests(&lead.chat).await;
    let ran_on = crate::lock(&lead.machine.log).ran_on.last().cloned();
    assert_eq!(ran_on, Some((HAND, Some("sol".into()))));
}

/// Neither does a model the person has for chats outside projects come in,
/// nor one from before the project's was picked.
#[tokio::test]
async fn a_switch_of_the_coordinators_agent_takes_the_projects_model() {
    let lead = Lead::on(machine()).await;
    {
        let mut config = lead.daemon.core.config.write().unwrap();
        config.harness.codex.default_model = "terra".into();
    }
    lead.picks(Seat::Coordinator, HAND, Some("sol")).await;
    let switches = [(LEAD, "opus"), (HAND, "sol"), (LEAD, "opus")];
    for (n, (agent, model)) in switches.into_iter().enumerate() {
        let set = Request::SetThreadHarness {
            thread_id: lead.chat.clone(),
            harness: id(agent),
            model: None,
            effort: None,
        };
        lead.daemon.core.handle(set).await.unwrap();
        lead.person_writes(&format!("Go on as {agent}, {n}")).await;
        let ran_on = || crate::lock(&lead.machine.log).ran_on.last().cloned();
        let what = format!("{agent} runs on {model}");
        until(&what, || ran_on() == Some((agent, Some(model.into())))).await;
        lead.rests(&lead.chat).await;
        let chat = lead.chat_of(&lead.chat);
        assert_eq!((chat.harness.0, chat.model), on(agent, model));
        assert!(!chat.own_model);
    }
}

/// One whose list says nothing of which is the bigger runs on its own until
/// one is picked, and again when that is taken back.
#[tokio::test]
async fn an_agents_own_model_comes_back_when_a_pick_goes() {
    let machine = machine();
    let plain = offers(&[("auto", "Auto", ""), ("default", "Default", "")]);
    crate::lock(&machine.log).offers.insert(HAND, plain);
    let lead = Lead::on(machine).await;
    let own = (HAND.to_owned(), None);
    lead.picks(Seat::Threads, HAND, Some("auto")).await;
    assert_eq!(lead.begins(None).await, on(HAND, "auto"));
    let thread = lead.threads()[0].id.clone();
    lead.rests(&thread).await;
    lead.picks(Seat::Threads, HAND, None).await;
    assert_eq!(lead.begins(None).await, own);
    let lead = lead.again().await;
    crate::lock(&lead.machine.log).ran_on.clear();
    lead.daemon.write(&thread, "Go on").await;
    let ran_on = || crate::lock(&lead.machine.log).ran_on.clone();
    until("it runs on its own", || ran_on().contains(&(HAND, None))).await;
    assert_eq!(lead.chat_of(&thread).model, None);
}

/// One that lists nothing is started all the same, and isn't asked before
/// every chat.
#[tokio::test]
async fn an_agent_without_a_list_starts() {
    let machine = machine();
    crate::lock(&machine.log).offers.remove(HAND);
    let lead = Lead::on(machine).await;
    lead.picks(Seat::Threads, HAND, None).await;
    let own = (HAND.to_owned(), None);
    assert_eq!(lead.begins(None).await, own);
    assert_eq!(lead.begins(None).await, own);
    let asked = crate::lock(&lead.machine.log).asked_for_models.clone();
    assert_eq!(asked.get(HAND), Some(&1));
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

    let lead = lead.again().await;
    let (daemon, machine) = (&lead.daemon, &lead.machine);
    for (chat, model) in [(&follows, "terra-7"), (&own, "sol")] {
        crate::lock(&machine.log).ran_on.clear();
        daemon.write(chat, &format!("Go on with {model}")).await;
        // (The coordinator may be told something meanwhile.)
        let ran_on = || {
            let ran_on = crate::lock(&machine.log).ran_on.clone();
            ran_on.into_iter().find(|(agent, _)| *agent == HAND)
        };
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

/// Whoever followed the project does so again, and isn't asked for the refused
/// one at every start.
#[tokio::test]
async fn a_model_the_agent_refuses_is_no_pick() {
    let lead = Lead::on(machine()).await;
    for all in crate::lock(&lead.machine.log).offers.values_mut() {
        all.extend(offers(&[("refused", "Another", "")]));
    }
    lead.person_writes("Begin").await;
    lead.rests(&lead.chat).await;
    let refuses = async |chat: &ThreadId| {
        let before = lead.chat_of(chat).model;
        lead.picks_in(chat, Some("refused")).await;
        until("it goes back", || lead.chat_of(chat).model == before).await;
        lead.chat_of(chat).own_model
    };
    let picked = || {
        let defaults = lead.defaults();
        let picked = defaults.picked(Seat::Coordinator, &id(LEAD));
        picked.map(str::to_owned)
    };
    assert_eq!(lead.chat_of(&lead.chat).model.as_deref(), Some("opus"));
    refuses(&lead.chat).await;
    assert_eq!(picked(), None);
    lead.picks_in(&lead.chat, Some("haiku")).await;
    refuses(&lead.chat).await;
    assert_eq!(picked().as_deref(), Some("haiku"));

    lead.begins(Some(HAND)).await;
    let thread = lead.threads()[0].id.clone();
    lead.rests(&thread).await;
    assert_eq!(lead.chat_of(&thread).model.as_deref(), Some("terra"));
    assert!(!refuses(&thread).await, "it follows the project");
    lead.picks_in(&thread, Some("sol")).await;
    assert!(refuses(&thread).await, "it has its own still");
}

/// Global Coordinator / Threads model and live per-model effort defaults apply at
/// creation, yield to explicit project overrides, and validate against live metadata.
#[tokio::test]
async fn global_role_defaults_apply_and_validate_against_live_metadata() {
    let machine = machine();
    // Give LEAD live effort lists so effort validation is exercised.
    if let Some(list) = crate::lock(&machine.log).offers.get_mut(LEAD) {
        for model in list.iter_mut() {
            if model.id == "opus" {
                model.efforts = vec!["low".into(), "high".into()];
            } else if model.id == "haiku" {
                model.efforts = vec!["low".into()];
            }
        }
    }
    let lead = Lead::on(machine).await;
    {
        let mut config = lead.daemon.core.config.write().unwrap();
        config.harness.claude.coordinator_model = Some("haiku".into());
        config.harness.claude.coordinator_effort = Some("low".into());
        config.harness.claude.threads_model = Some("opus".into());
        // Unsupported effort for opus (`minimal`) must be rejected by live validation.
        config.harness.claude.threads_effort = Some("minimal".into());
    }
    // Ensure LEAD's live model metadata is loaded so validation runs against it.
    let _ = lead.daemon.core.list_models(&id(LEAD), false).await;

    // Verify model_in / effort_in directly via seat_new on fresh coordinator & thread.
    let project = lead.daemon.core.project(&lead.project).unwrap();
    let mut coord = lead
        .daemon
        .core
        .new_coordinator(&project, id(LEAD))
        .unwrap();
    assert_eq!(coord.model.as_deref(), Some("haiku"));
    assert_eq!(coord.effort.as_deref(), Some("low"));

    // Thread creation picks up global threads_model, rejects unsupported effort.
    lead.begins(Some(LEAD)).await;
    let first_id = lead.threads()[0].id.clone();
    let thread = lead.chat_of(&first_id);
    assert_eq!(thread.model.as_deref(), Some("opus"));
    assert_eq!(thread.effort.as_deref(), None);

    // Valid global effort applies on thread creation.
    {
        let mut config = lead.daemon.core.config.write().unwrap();
        config.harness.claude.threads_effort = Some("high".into());
    }
    lead.begins(Some(LEAD)).await;
    let thread2 = lead
        .threads()
        .into_iter()
        .find(|t| t.id != first_id)
        .unwrap();
    assert_eq!(thread2.model.as_deref(), Some("opus"));
    assert_eq!(thread2.effort.as_deref(), Some("high"));

    // Explicit project override wins over global coordinator default.
    lead.picks(Seat::Coordinator, LEAD, Some("opus")).await;
    let project = lead.daemon.core.project(&lead.project).unwrap();
    coord.effort = None;
    lead.daemon.core.seat_new(&project, &mut coord);
    assert_eq!(coord.model.as_deref(), Some("opus"));
}

/// Nonempty ordinary `default_effort` must not shadow role effort, a coordinator
/// sharing the project's agent must not inherit project thread `d.effort`, and a
/// cold model cache must fail closed until live metadata validates the effort.
#[tokio::test]
async fn role_effort_precedence_and_cold_cache_validation() {
    let machine = machine();
    if let Some(list) = crate::lock(&machine.log).offers.get_mut(LEAD) {
        for model in list.iter_mut() {
            if model.id == "opus" {
                model.efforts = vec!["low".into(), "high".into()];
            }
        }
    }
    let lead = Lead::on(machine).await;
    {
        let mut config = lead.daemon.core.config.write().unwrap();
        // Ordinary harness default is "low"; role defaults are "high".
        config.harness.claude.default_effort = "low".into();
        config.harness.claude.coordinator_model = Some("opus".into());
        config.harness.claude.coordinator_effort = Some("high".into());
        config.harness.claude.threads_model = Some("opus".into());
        config.harness.claude.threads_effort = Some("high".into());
    }
    let _ = lead.daemon.core.list_models(&id(LEAD), false).await;

    // 1. Nonempty ordinary default_effort must NOT shadow role coordinator/threads effort.
    let project = lead.daemon.core.project(&lead.project).unwrap();
    let coord = lead
        .daemon
        .core
        .new_coordinator(&project, id(LEAD))
        .unwrap();
    assert_eq!(coord.effort.as_deref(), Some("high"));
    let Response::Thread { thread } = lead
        .daemon
        .core
        .handle(Request::CreateThread {
            project_id: lead.project.clone(),
            harness: id(LEAD),
            title: None,
        })
        .await
        .unwrap()
    else {
        panic!("expected thread");
    };
    assert_eq!(thread.effort.as_deref(), Some("high"));

    // 2. Same-harness project thread effort (`d.effort = "low"`) applies to threads
    // on that agent, never to the coordinator sharing the same harness.
    let mut defaults = lead.defaults();
    defaults.agent = Some(id(LEAD));
    defaults.effort = Some("low".into());
    lead.daemon
        .core
        .handle(Request::SetProjectDefaults {
            project_id: lead.project.clone(),
            defaults,
        })
        .await
        .unwrap();
    let project = lead.daemon.core.project(&lead.project).unwrap();
    let coord_same = lead
        .daemon
        .core
        .new_coordinator(&project, id(LEAD))
        .unwrap();
    assert_eq!(coord_same.effort.as_deref(), Some("high"));
    let Response::Thread {
        thread: thread_same,
    } = lead
        .daemon
        .core
        .handle(Request::CreateThread {
            project_id: lead.project.clone(),
            harness: id(LEAD),
            title: None,
        })
        .await
        .unwrap()
    else {
        panic!("expected thread");
    };
    assert_eq!(thread_same.effort.as_deref(), Some("low"));

    // 3. Cold model cache fails closed until live metadata arrives.
    crate::lock(&lead.daemon.core.models).remove(LEAD);
    {
        let mut defaults = lead.defaults();
        defaults.effort = None;
        lead.daemon
            .core
            .handle(Request::SetProjectDefaults {
                project_id: lead.project.clone(),
                defaults,
            })
            .await
            .unwrap();
    }
    let project = lead.daemon.core.project(&lead.project).unwrap();
    let cold_coord = lead
        .daemon
        .core
        .new_coordinator(&project, id(LEAD))
        .unwrap();
    assert_eq!(
        cold_coord.effort, None,
        "cold cache must not accept unvalidated effort"
    );
    assert_eq!(
        lead.daemon.core.projects_effort(&cold_coord, &id(LEAD)),
        Some(None)
    );
    // Once live metadata is loaded, valid effort resolves and invalid effort stays None.
    let _ = lead.daemon.core.list_models(&id(LEAD), false).await;
    assert_eq!(
        lead.daemon.core.projects_effort(&cold_coord, &id(LEAD)),
        Some(Some("high".into()))
    );
    {
        let mut config = lead.daemon.core.config.write().unwrap();
        config.harness.claude.coordinator_effort = Some("minimal".into());
    }
    assert_eq!(
        lead.daemon.core.projects_effort(&cold_coord, &id(LEAD)),
        Some(None)
    );
}

/// When a thread's model changes before launch to one that does not support a
/// previously inherited effort, the launch path revalidates against the final
/// model and omits the stale effort while preserving explicit choices (`!effort_inherited`).
#[tokio::test]
async fn launch_revalidates_inherited_effort_after_model_change() {
    let machine = machine();
    if let Some(list) = crate::lock(&machine.log).offers.get_mut(LEAD) {
        for model in list.iter_mut() {
            if model.id == "opus" {
                model.efforts = vec!["low".into(), "high".into()];
            } else if model.id == "haiku" {
                model.efforts = vec!["low".into()];
            }
        }
    }
    let lead = Lead::on(machine).await;
    {
        let mut config = lead.daemon.core.config.write().unwrap();
        config.harness.claude.threads_model = Some("opus".into());
        config.harness.claude.threads_effort = Some("high".into());
    }
    let _ = lead.daemon.core.list_models(&id(LEAD), false).await;

    let Response::Thread { thread } = lead
        .daemon
        .core
        .handle(Request::CreateThread {
            project_id: lead.project.clone(),
            harness: id(LEAD),
            title: None,
        })
        .await
        .unwrap()
    else {
        panic!("expected thread");
    };
    assert_eq!(thread.model.as_deref(), Some("opus"));
    assert_eq!(thread.effort.as_deref(), Some("high"));
    assert!(thread.effort_inherited);

    // Project switches threads to haiku, which does not support "high".
    lead.picks(Seat::Threads, LEAD, Some("haiku")).await;
    {
        let mut log = crate::lock(&lead.machine.log);
        log.ran_on.clear();
        log.efforts.clear();
    }
    lead.daemon.write(&thread.id, "Go").await;
    let launched = || {
        let log = crate::lock(&lead.machine.log);
        log.ran_on
            .iter()
            .zip(log.efforts.iter())
            .find(|((agent, model), _)| *agent == LEAD && model.as_deref() == Some("haiku"))
            .map(|(_, effort)| effort.clone())
    };
    until("launched on haiku", || launched().is_some()).await;
    assert_eq!(
        launched().unwrap(),
        None,
        "stale inherited effort must not be passed to haiku at launch"
    );
    assert_eq!(lead.chat_of(&thread.id).effort, None);

    // Explicit SetEffort clears `effort_inherited` and stays distinguishable.
    lead.daemon
        .core
        .handle(Request::SetEffort {
            thread_id: thread.id.clone(),
            effort: Some("low".into()),
            agent: None,
        })
        .await
        .unwrap();
    let updated = lead.chat_of(&thread.id);
    assert!(!updated.effort_inherited);
    assert_eq!(updated.effort.as_deref(), Some("low"));
}

/// On a cold model cache for a non-automatic harness (`opencode`), configuring
/// a role effort still triggers live model probing at launch so the effort is
/// validated and applied against the final live model.
#[tokio::test]
async fn cold_cache_non_automatic_harness_probes_and_validates_role_effort() {
    let mut machine = machine();
    machine.extra_script = Some((HarnessId::OPENCODE, rest));
    let mut opencode_model = ModelInfo {
        id: "go-fast".into(),
        display_name: "Go Fast".into(),
        is_default: true,
        ..ModelInfo::default()
    };
    opencode_model.efforts = vec!["low".into(), "high".into()];
    crate::lock(&machine.log)
        .offers
        .insert(HarnessId::OPENCODE, vec![opencode_model]);
    assert!(
        !loft_protocol::project_models::has_automatic(&id(HarnessId::OPENCODE)),
        "test requires a non-automatic harness"
    );

    let lead = Lead::on(machine).await;
    {
        let mut config = lead.daemon.core.config.write().unwrap();
        config.harness.opencode.threads_model = Some("go-fast".into());
        config.harness.opencode.threads_effort = Some("high".into());
    }
    lead.picks(Seat::Threads, HarnessId::OPENCODE, None).await;
    crate::lock(&lead.daemon.core.models).remove(HarnessId::OPENCODE);

    let Response::Thread { thread } = lead
        .daemon
        .core
        .handle(Request::CreateThread {
            project_id: lead.project.clone(),
            harness: id(HarnessId::OPENCODE),
            title: None,
        })
        .await
        .unwrap()
    else {
        panic!("expected thread");
    };
    assert_eq!(thread.harness.as_str(), HarnessId::OPENCODE);
    assert_eq!(thread.effort, None, "cold cache fails closed at creation");

    {
        let mut log = crate::lock(&lead.machine.log);
        log.ran_on.clear();
        log.efforts.clear();
        log.asked_for_models.clear();
    }
    lead.daemon.write(&thread.id, "Go").await;
    let launched = || {
        let log = crate::lock(&lead.machine.log);
        log.ran_on
            .iter()
            .zip(log.efforts.iter())
            .find(|((agent, model), _)| {
                *agent == HarnessId::OPENCODE && model.as_deref() == Some("go-fast")
            })
            .map(|(_, effort)| effort.clone())
    };
    until("launched on opencode", || launched().is_some()).await;
    assert_eq!(
        crate::lock(&lead.machine.log)
            .asked_for_models
            .get(HarnessId::OPENCODE),
        Some(&1)
    );
    assert_eq!(launched().unwrap().as_deref(), Some("high"));
    assert_eq!(lead.chat_of(&thread.id).effort.as_deref(), Some("high"));
}

/// A nonempty explicit effort on a cold non-automatic harness triggers live
/// model probing, is omitted from `SessionConfig` when metadata cannot validate
/// it, and remains saved on the thread for later reconsideration.
#[tokio::test]
async fn cold_cache_explicit_effort_probes_omits_when_unvalidated_and_preserves_saved() {
    let mut machine = machine();
    machine.extra_script = Some((HarnessId::OPENCODE, rest));
    // Intentionally leave OPENCODE offers empty so live metadata cannot validate "high".
    crate::lock(&machine.log).offers.remove(HarnessId::OPENCODE);
    let lead = Lead::on(machine).await;
    lead.picks(Seat::Threads, HarnessId::OPENCODE, None).await;
    crate::lock(&lead.daemon.core.models).remove(HarnessId::OPENCODE);

    let Response::Thread { thread } = lead
        .daemon
        .core
        .handle(Request::CreateThread {
            project_id: lead.project.clone(),
            harness: id(HarnessId::OPENCODE),
            title: None,
        })
        .await
        .unwrap()
    else {
        panic!("expected thread");
    };
    lead.daemon
        .core
        .handle(Request::SetEffort {
            thread_id: thread.id.clone(),
            effort: Some("high".into()),
            agent: None,
        })
        .await
        .unwrap();
    let before = lead.chat_of(&thread.id);
    assert!(!before.effort_inherited);
    assert_eq!(before.effort.as_deref(), Some("high"));

    {
        let mut log = crate::lock(&lead.machine.log);
        log.ran_on.clear();
        log.efforts.clear();
        log.asked_for_models.clear();
    }
    lead.daemon.write(&thread.id, "Go").await;
    let launched = || {
        let log = crate::lock(&lead.machine.log);
        log.ran_on
            .iter()
            .zip(log.efforts.iter())
            .find(|((agent, _), _)| *agent == HarnessId::OPENCODE)
            .map(|(_, effort)| effort.clone())
    };
    until("launched on opencode", || launched().is_some()).await;
    assert_eq!(
        crate::lock(&lead.machine.log)
            .asked_for_models
            .get(HarnessId::OPENCODE),
        Some(&1),
        "cold cache must probe even for explicit effort on non-automatic harness"
    );
    assert_eq!(
        launched().unwrap(),
        None,
        "unvalidated explicit effort must be omitted from SessionConfig"
    );
    assert_eq!(
        lead.chat_of(&thread.id).effort.as_deref(),
        Some("high"),
        "saved explicit effort must remain preserved on the thread"
    );
}

/// Legacy saved threads and harness sessions deserialized without
/// `effort_inherited` preserve their saved effort across relaunch and when
/// switching back to a saved harness, instead of being overwritten by role defaults.
#[tokio::test]
async fn legacy_saved_effort_without_flag_survives_relaunch_and_harness_switch() {
    let machine = machine();
    if let Some(list) = crate::lock(&machine.log).offers.get_mut(LEAD) {
        for model in list.iter_mut() {
            if model.id == "opus" {
                model.efforts = vec!["low".into(), "high".into()];
            }
        }
    }
    if let Some(list) = crate::lock(&machine.log).offers.get_mut(HAND) {
        for model in list.iter_mut() {
            if model.id == "terra" {
                model.efforts = vec!["low".into(), "high".into()];
            }
        }
    }
    let lead = Lead::on(machine).await;
    {
        let mut config = lead.daemon.core.config.write().unwrap();
        config.harness.claude.threads_model = Some("opus".into());
        config.harness.claude.threads_effort = Some("high".into());
        config.harness.codex.threads_model = Some("terra".into());
        config.harness.codex.threads_effort = Some("high".into());
    }
    let _ = lead.daemon.core.list_models(&id(LEAD), false).await;
    let _ = lead.daemon.core.list_models(&id(HAND), false).await;

    let Response::Thread { thread: created } = lead
        .daemon
        .core
        .handle(Request::CreateThread {
            project_id: lead.project.clone(),
            harness: id(LEAD),
            title: None,
        })
        .await
        .unwrap()
    else {
        panic!("expected thread");
    };
    let mut legacy_json = serde_json::to_value(&created).unwrap();
    legacy_json
        .as_object_mut()
        .unwrap()
        .remove("effort_inherited");
    legacy_json["effort"] = json!("low");
    legacy_json["harness_sessions"] = json!({
        HAND: { "effort": "low" }
    });
    let legacy: Thread = serde_json::from_value(legacy_json).unwrap();
    assert!(!legacy.effort_inherited);
    assert_eq!(legacy.effort.as_deref(), Some("low"));
    assert!(!legacy.harness_sessions[HAND].effort_inherited);
    assert_eq!(legacy.harness_sessions[HAND].effort.as_deref(), Some("low"));

    lead.daemon
        .core
        .commit(vec![loft_protocol::Event::ThreadUpdated {
            thread: legacy.clone(),
        }])
        .unwrap();

    // Relaunch keeps legacy saved "low" rather than overwriting with role default "high".
    {
        let mut log = crate::lock(&lead.machine.log);
        log.ran_on.clear();
        log.efforts.clear();
    }
    lead.daemon.write(&legacy.id, "Go").await;
    let launched = || {
        let log = crate::lock(&lead.machine.log);
        log.ran_on
            .iter()
            .zip(log.efforts.iter())
            .find(|((agent, _), _)| *agent == LEAD)
            .map(|(_, effort)| effort.clone())
    };
    until("launched legacy thread on lead", || launched().is_some()).await;
    assert_eq!(launched().unwrap().as_deref(), Some("low"));
    assert_eq!(lead.chat_of(&legacy.id).effort.as_deref(), Some("low"));
    lead.rests(&legacy.id).await;

    // Switching to saved legacy HAND session (with absent flag) preserves "low".
    lead.daemon
        .core
        .handle(Request::SetThreadHarness {
            thread_id: legacy.id.clone(),
            harness: id(HAND),
            model: None,
            effort: None,
        })
        .await
        .unwrap();
    let switched = lead.chat_of(&legacy.id);
    assert!(!switched.effort_inherited);
    assert_eq!(switched.effort.as_deref(), Some("low"));
}

/// Supplying an explicit effort on a same-harness `SetThreadHarness` call
/// clears `effort_inherited` even when the value already matches the inherited
/// one, so later role-default changes do not overwrite it at launch.
#[tokio::test]
async fn same_harness_explicit_effort_marks_owned_even_when_unchanged() {
    let machine = machine();
    if let Some(list) = crate::lock(&machine.log).offers.get_mut(LEAD) {
        for model in list.iter_mut() {
            if model.id == "opus" {
                model.efforts = vec!["low".into(), "high".into()];
            }
        }
    }
    let lead = Lead::on(machine).await;
    {
        let mut config = lead.daemon.core.config.write().unwrap();
        config.harness.claude.threads_model = Some("opus".into());
        config.harness.claude.threads_effort = Some("high".into());
    }
    let _ = lead.daemon.core.list_models(&id(LEAD), false).await;

    let Response::Thread { thread } = lead
        .daemon
        .core
        .handle(Request::CreateThread {
            project_id: lead.project.clone(),
            harness: id(LEAD),
            title: None,
        })
        .await
        .unwrap()
    else {
        panic!("expected thread");
    };
    assert!(thread.effort_inherited);
    assert_eq!(thread.effort.as_deref(), Some("high"));

    // Same harness, same value as inherited: must still become explicitly owned.
    lead.daemon
        .core
        .handle(Request::SetThreadHarness {
            thread_id: thread.id.clone(),
            harness: id(LEAD),
            model: None,
            effort: Some("high".into()),
        })
        .await
        .unwrap();
    let pinned = lead.chat_of(&thread.id);
    assert!(!pinned.effort_inherited);
    assert_eq!(pinned.effort.as_deref(), Some("high"));

    // Changing global role default must not overwrite the now-explicit effort.
    {
        let mut config = lead.daemon.core.config.write().unwrap();
        config.harness.claude.threads_effort = Some("low".into());
    }
    {
        let mut log = crate::lock(&lead.machine.log);
        log.ran_on.clear();
        log.efforts.clear();
    }
    lead.daemon.write(&thread.id, "Go").await;
    let launched = || {
        let log = crate::lock(&lead.machine.log);
        log.ran_on
            .iter()
            .zip(log.efforts.iter())
            .find(|((agent, _), _)| *agent == LEAD)
            .map(|(_, effort)| effort.clone())
    };
    until("launched pinned thread", || launched().is_some()).await;
    assert_eq!(launched().unwrap().as_deref(), Some("high"));
    assert_eq!(lead.chat_of(&thread.id).effort.as_deref(), Some("high"));
}

/// An unmatched concrete launch model must not borrow efforts from an offered
/// automatic or default model (both inherited and explicit paths).
#[tokio::test]
async fn unmatched_concrete_model_does_not_borrow_default_effort_list() {
    let machine = machine();
    if let Some(list) = crate::lock(&machine.log).offers.get_mut(LEAD) {
        for model in list.iter_mut() {
            if model.id == "opus" {
                model.is_default = true;
                model.efforts = vec!["low".into(), "high".into()];
            } else if model.id == "sonnet" {
                model.efforts = vec!["low".into(), "high".into()];
            }
        }
    }
    let lead = Lead::on(machine).await;
    {
        let mut config = lead.daemon.core.config.write().unwrap();
        config.harness.claude.threads_effort = Some("high".into());
    }
    let _ = lead.daemon.core.list_models(&id(LEAD), false).await;

    let project = lead.daemon.core.project(&lead.project).unwrap();
    // Automatic/unset model uses the offered automatic/default model's effort list.
    assert_eq!(
        lead.daemon
            .core
            .effort_in(&project.defaults, Seat::Threads, &id(LEAD), None),
        Some("high".into())
    );
    assert_eq!(
        lead.daemon
            .core
            .effort_in(&project.defaults, Seat::Threads, &id(LEAD), Some("auto")),
        Some("high".into())
    );
    // Unmatched concrete model must NOT borrow opus's effort list.
    assert_eq!(
        lead.daemon.core.effort_in(
            &project.defaults,
            Seat::Threads,
            &id(LEAD),
            Some("custom-missing"),
        ),
        None
    );

    let Response::Thread { thread } = lead
        .daemon
        .core
        .handle(Request::CreateThread {
            project_id: lead.project.clone(),
            harness: id(LEAD),
            title: None,
        })
        .await
        .unwrap()
    else {
        panic!("expected thread");
    };
    lead.daemon
        .core
        .handle(Request::SetModel {
            thread_id: thread.id.clone(),
            model: Some("custom-missing".into()),
            agent: None,
        })
        .await
        .unwrap();
    lead.daemon
        .core
        .handle(Request::SetEffort {
            thread_id: thread.id.clone(),
            effort: Some("high".into()),
            agent: None,
        })
        .await
        .unwrap();
    let before = lead.chat_of(&thread.id);
    assert!(before.own_model);
    assert!(!before.effort_inherited);
    assert_eq!(
        lead.daemon
            .core
            .validated_explicit_effort(&before, &id(LEAD), before.effort.as_deref()),
        None
    );

    {
        let mut log = crate::lock(&lead.machine.log);
        log.ran_on.clear();
        log.efforts.clear();
    }
    lead.daemon.write(&thread.id, "Go").await;
    let launched = || {
        let log = crate::lock(&lead.machine.log);
        log.ran_on
            .iter()
            .zip(log.efforts.iter())
            .find(|((agent, model), _)| {
                *agent == LEAD && model.as_deref() == Some("custom-missing")
            })
            .map(|(_, effort)| effort.clone())
    };
    until("launched with unmatched concrete model", || {
        launched().is_some()
    })
    .await;
    assert_eq!(
        launched().unwrap(),
        None,
        "must not pass effort validated only for the default model"
    );
    assert_eq!(
        lead.chat_of(&thread.id).effort.as_deref(),
        Some("high"),
        "saved explicit effort remains preserved on the thread"
    );
}
