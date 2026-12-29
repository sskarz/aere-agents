//! How the agents on this machine work, for the phone that shows and changes it: how new chats begin, the person's own keys, and what a
//! project says of its models and tells its agents. A key only comes in: none is ever said again, not even why a service refused it.

use std::collections::BTreeMap;
use std::sync::Arc;

use aere_wire::{
    AgentSetting, AgentSettings, KeyAnswer, KeyChange, KeyService as Service, Keys,
    ONLY_ON_THE_HOST, PickOption, ProjectSettings, SettingChange,
};
use loft_protocol::project_models::{Seat, automatic, has_automatic, offered, without_notes};
use loft_protocol::{
    HarnessId, KeyCheck, KeyService, LocalServer, MAX_INSTRUCTIONS, ModelInfo, Project, ProjectId,
    SecretString, ServiceKey,
};

use crate::agents::{Agent, MODE, Picker, choice, keep_current, models};
use crate::engine::{Engine, NewKey, UsualChange};
use crate::jobs::{CANT_DO, Problem};
use crate::text::{agent_name, one_line};

pub(crate) type Agents = BTreeMap<String, Agent>;

const CANT_SET: &str = "That can\u{2019}t be set there.";
const NO_MODEL: &str = "That model isn\u{2019}t offered any more.";

pub(crate) fn now(engine: &dyn Engine, agents: &Agents) -> AgentSettings {
    let keys = keys(&engine.keys());
    let setting = |(name, agent): (&String, &Agent)| {
        let kind = HarnessId(name.clone());
        let (mut options, is_left) = agent.usual_options(&kind, &engine.usual(&kind));
        let has_usual = engine.has_usual(&kind);
        // Signed out it offers nothing, but can be given a key.
        if agent.is_signed_out || !has_usual {
            options.clear();
        }
        AgentSetting {
            kind: name.clone(),
            name: agent_name(name),
            options,
            keeps_own_mode: (is_left && has_usual).then_some(true),
            keys: (name == HarnessId::OPENCODE).then(|| keys.clone()),
        }
    };
    let there = agents.iter().filter(|(_, agent)| agent.is_installed);
    AgentSettings {
        agents: there.map(setting).collect(),
        answers_projects: engine.answers_projects(),
    }
}

/// What a change comes to.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Step {
    Usual(HarnessId, Vec<UsualChange>),
    AnswersProjects(bool),
}

/// `Err`: why not, for the person.
pub(crate) fn step(
    engine: &dyn Engine,
    agents: &Agents,
    change: SettingChange,
) -> Result<Step, String> {
    let (name, id, value, is_sure) = match change {
        SettingChange::AnswersProjects { on } => return Ok(Step::AnswersProjects(on)),
        SettingChange::Usual {
            agent,
            option,
            value,
            is_sure,
        } => (agent, option, value, is_sure == Some(true)),
    };
    let there = agents.get(&name).filter(|it| it.is_installed);
    let agent = there.filter(|it| !it.is_signed_out).ok_or(CANT_SET)?;
    let kind = HarnessId(name);
    if !engine.has_usual(&kind) {
        return Err(CANT_SET.into());
    }
    let usual = engine.usual(&kind);
    let (options, _) = agent.usual_options(&kind, &usual);
    let option = options.iter().find(|one| one.id == id).ok_or(CANT_SET)?;
    let Some(value) = value else {
        return match &*id {
            MODE => Ok(Step::Usual(kind, vec![UsualChange::Mode(None)])),
            _ => Err(CANT_SET.into()),
        };
    };
    if !option.choices.iter().any(|choice| choice.value == value) {
        let name = agent_name(kind.as_str());
        return Err(format!("{name} doesn\u{2019}t offer that any more."));
    }
    let picker = Picker {
        is_phone: true,
        is_sure,
    };
    if !picker.may(&value, option) {
        return Err(ONLY_ON_THE_HOST.into());
    }
    let change = agent.usual_change(&id, &value).ok_or(CANT_SET)?;
    let mut changes = vec![change];
    // The other model may not have that much thinking.
    if let (UsualChange::Model(model), Some(effort)) = (&changes[0], &usual.effort)
        && agent.lacks_effort(model.as_deref(), effort)
    {
        changes.push(UsualChange::Effort(None));
    }
    Ok(Step::Usual(kind, changes))
}

pub(crate) async fn take(engine: Arc<dyn Engine>, step: Step) -> Problem {
    let took = match step {
        Step::AnswersProjects(on) => engine.set_answers_projects(on).await,
        Step::Usual(kind, changes) => {
            let mut took = Ok(());
            for change in changes {
                took = engine.set_usual(kind.clone(), change).await;
                if took.is_err() {
                    break;
                }
            }
            took
        }
    };
    took.err().map(|_| CANT_DO.to_owned())
}

/// In the order of the settings here.
const SERVICES: [(KeyService, &str, &str); 5] = [
    (KeyService::OpenRouter, "openrouter", "OpenRouter"),
    (KeyService::Anthropic, "anthropic", "Anthropic"),
    (KeyService::OpenAi, "openai", "OpenAI"),
    (KeyService::Gemini, "gemini", "Google Gemini"),
    (KeyService::Local, "local", "Your own server"),
];

fn keys(kept: &[ServiceKey]) -> Keys {
    let services = SERVICES.iter().map(|(service, id, name)| {
        let kept = kept.iter().find(|one| one.service == *service);
        let name = match kept.and_then(|one| one.server) {
            Some(LocalServer::Ollama) => "Ollama",
            Some(LocalServer::LmStudio) => "LM Studio",
            Some(LocalServer::Other) => "OpenAI-style server",
            None => name,
        };
        let problem = kept.and_then(|one| match one.check {
            KeyCheck::Refused => Some("Refused"),
            KeyCheck::NotRunning => Some("Not running"),
            KeyCheck::Problem => Some("Not checked"),
            KeyCheck::Unknown | KeyCheck::Works | KeyCheck::Models(_) => None,
        });
        Service {
            id: (*id).into(),
            name: name.into(),
            shown: kept.map(|one| one_line(&one.shown, 200)),
            problem: problem.map(str::to_owned),
            is_address: (*service == KeyService::Local).then_some(true),
            is_only_there: kept.and_then(|one| one.is_connected.then_some(true)),
            ends_sign_in: None,
        }
    });
    Keys {
        services: services.collect(),
        ..Keys::default()
    }
}

/// Only OpenCode is given any here.
pub(crate) async fn change_key(engine: Arc<dyn Engine>, change: KeyChange) -> KeyAnswer {
    let not = |why: &str| KeyAnswer {
        problem: Some(why.to_owned()),
        may_insist: None,
    };
    let (KeyChange::Put { agent, service, .. } | KeyChange::Remove { agent, service }) = &change;
    let known = SERVICES.iter().find(|(_, id, _)| id == service);
    let Some((service, ..)) = known.filter(|_| agent == HarnessId::OPENCODE) else {
        return not(CANT_SET);
    };
    let kept = || {
        let mut kept = engine.keys().into_iter();
        kept.find(|one| one.service == *service)
    };
    let (key, address, is_sure) = match &change {
        KeyChange::Remove { .. } => {
            let is_gone = engine.remove_key(*service).await.is_ok() && kept().is_none();
            return if is_gone {
                KeyAnswer::default()
            } else {
                not("It couldn\u{2019}t be removed.")
            };
        }
        KeyChange::Put {
            key,
            address,
            is_sure,
            ..
        } => (key, address, *is_sure == Some(true)),
    };
    let key = key.as_ref().map(|key| key.expose().trim());
    let key = key.filter(|key| !key.is_empty()).map(SecretString::new);
    let new = if *service == KeyService::Local {
        // The one that is kept goes along only when the person here says so.
        if key.is_none() && kept().is_some_and(|one| one.has_key) {
            return not("This server has a key. Paste it again too.");
        }
        let address = address.clone().unwrap_or_default();
        NewKey::Server(server_at(&address), address, key)
    } else {
        // Connected in the browser here, and changed here.
        if kept().is_some_and(|one| one.is_connected) {
            return not(CANT_SET);
        }
        NewKey::Key(*service, key.unwrap_or_else(|| SecretString::new("")))
    };
    match engine.put_key(new, is_sure).await {
        Ok(()) => KeyAnswer::default(),
        Err(kept_not) => KeyAnswer {
            problem: Some(one_line(&kept_not.why, 300)),
            may_insist: kept_not.may_insist.then_some(true),
        },
    }
}

/// What answers there, by its usual port.
fn server_at(address: &str) -> LocalServer {
    let rest = address.split_once("://").map_or(address, |(_, rest)| rest);
    let host = rest.trim().split(['/', '?', '#']).next().unwrap_or("");
    match host.rsplit_once(':') {
        Some((_, "11434")) => LocalServer::Ollama,
        Some((_, "1234")) => LocalServer::LmStudio,
        _ => LocalServer::Other,
    }
}

// A project's

const COORDINATOR: &str = "coordinator";
const THREADS: &str = "thread";
/// The name of the option for the agent that threads have.
const OF_THREADS: &str = "Threads";

/// What the coordinator uses, and what new threads begin with, for each agent that says its models here. `main`: the coordinator's agent, or
/// the one it would get.
pub(crate) fn models_of(
    project: &Project,
    main: Option<HarnessId>,
    agents: &Agents,
) -> Vec<PickOption> {
    let there = agents.iter().filter(|(_, agent)| agent.is_installed);
    let there: Vec<_> = there.map(|(name, _)| HarnessId(name.clone())).collect();
    let Some(main) = main.or_else(|| there.first().cloned()) else {
        return Vec::new();
    };
    let used = project.defaults.agent.clone().unwrap_or(main.clone());
    let others = there.into_iter().filter(|kind| *kind != used);
    let others = others.map(|kind| {
        let name = format!("{} threads", agent_name(kind.as_str()));
        (Seat::Threads, kind, name)
    });
    let first = [
        (Seat::Coordinator, main, "Coordinator".to_owned()),
        (Seat::Threads, used.clone(), OF_THREADS.to_owned()),
    ];
    let all = first.into_iter().chain(others);
    all.filter_map(|(seat, kind, name)| {
        let known = agents.get(kind.as_str());
        let known = known.map_or(&[][..], |agent| &agent.models);
        // (The one picked for threads all the same: that it is theirs is to be seen.)
        let is_picked = seat == Seat::Threads && project.defaults.agent.as_ref() == Some(&kind);
        let is_shown = !known.is_empty() || is_picked;
        is_shown.then(|| model_option(project, seat, &kind, name, known))
    })
    .collect()
}

fn model_option(
    project: &Project,
    seat: Seat,
    kind: &HarnessId,
    name: String,
    known: &[ModelInfo],
) -> PickOption {
    let first = match automatic(seat, kind, known) {
        Some(now) => format!("Automatic ({})", without_notes(&now.display_name)),
        None if has_automatic(kind) => "Automatic".to_owned(),
        None => format!("Same as other {} chats", agent_name(kind.as_str())),
    };
    let picked = project.defaults.picked(seat, kind);
    let picked = picked.and_then(|picked| offered(known, picked));
    let value = picked.map(|model| model.id.clone()).unwrap_or_default();
    let mut choices = models(known);
    if !value.is_empty() {
        keep_current(&mut choices, &value);
    }
    choices.insert(0, choice("", &one_line(&first, 200)));
    let seat = match seat {
        Seat::Coordinator => COORDINATOR,
        Seat::Threads => THREADS,
    };
    PickOption {
        id: format!("{seat}.{kind}"),
        name,
        kind: "model".into(),
        value,
        choices,
        usual: None,
    }
}

/// The model a new thread there begins with, or its coordinator uses, for each agent the project has a say in.
pub(crate) fn begins_with(
    project: &Project,
    seat: Seat,
    agents: &Agents,
) -> Option<BTreeMap<String, String>> {
    let there = agents
        .iter()
        .filter(|(_, agent)| agent.is_installed && !agent.models.is_empty());
    let all: BTreeMap<_, _> = there
        .filter_map(|(name, agent)| {
            let kind = HarnessId(name.clone());
            let model = project.defaults.model_for(seat, &kind, &agent.models)?;
            Some((name.clone(), offered(&agent.models, &model)?.id.clone()))
        })
        .collect();
    (!all.is_empty()).then_some(all)
}

pub(crate) async fn of_project(
    engine: Arc<dyn Engine>,
    project: ProjectId,
    models: Vec<PickOption>,
) -> Option<ProjectSettings> {
    let instructions = engine.instructions(project).await.ok()?;
    Some(ProjectSettings {
        instructions,
        most: MAX_INSTRUCTIONS as i64,
        models,
    })
}

/// `before`: what the person saw as they wrote `text`.
pub(crate) async fn instruct(
    engine: Arc<dyn Engine>,
    project: ProjectId,
    text: String,
    before: String,
) -> Problem {
    const CHANGED: &str =
        "The instructions were changed on that machine meanwhile. Save again to replace them.";
    // Nothing but blanks is none.
    let or_none = |text: String| {
        if text.trim().is_empty() {
            String::new()
        } else {
            text
        }
    };
    let (text, before) = (or_none(text), or_none(before));
    let now = |project| {
        let engine = engine.clone();
        async move { engine.instructions(project).await.ok().map(or_none) }
    };
    let Some(is) = now(project.clone()).await else {
        return Some(CANT_DO.into());
    };
    if is == text {
        return None;
    }
    if is != before {
        return Some(CHANGED.into());
    }
    let took = engine.instruct(project.clone(), text, is.clone()).await;
    let error = took.err()?;
    // In between.
    if now(project).await.is_some_and(|now| now != is) {
        return Some(CHANGED.into());
    }
    Some(one_line(&error.message, 300))
}

/// A choice of [`models_of`], which are the `offered` ones.
pub(crate) fn picked_model(
    project: &Project,
    offered: &[PickOption],
    option: &str,
    value: &str,
) -> Result<Option<(Seat, HarnessId, Option<String>)>, String> {
    let one = offered.iter().find(|one| one.id == option);
    let one = one.filter(|one| one.choices.iter().any(|it| it.value == value));
    let one = one.ok_or(NO_MODEL)?;
    let (seat, kind) = option.split_once('.').ok_or(NO_MODEL)?;
    let kind = HarnessId(kind.to_owned());
    let seat = match seat {
        COORDINATOR => Seat::Coordinator,
        _ => Seat::Threads,
    };
    let model = Some(value).filter(|value| !value.is_empty());
    // A model of another agent than the threads have now is a change of agent, also when it was picked there before.
    let is_theirs = seat == Seat::Coordinator || one.name == OF_THREADS;
    let is_so = is_theirs && project.defaults.picked(seat, &kind) == model;
    Ok((!is_so).then(|| (seat, kind, model.map(str::to_owned))))
}
