// Changed for Aere Agents: new here.
//! What a project's coordinator and its threads run on (`Request::SetModel`,
//! `SetThreadHarness`, `SetProjectDefaults`; the rules are
//! `loft_protocol::project_models`). The coordinator takes a change at once,
//! a thread as its agent starts, unless a model was picked in the thread
//! itself (`Thread::own_model`).

use crate::thread::{ThreadCmd, another_agent};
use crate::{Core, CoreResult, lock};
use loft_protocol::project_models::{Seat, has_automatic};
use loft_protocol::{
    ErrorBody, ErrorCode, Event, HarnessId, Project, ProjectDefaults, ProjectId, Response, Thread,
    ThreadId, ThreadRole,
};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long a message waits for an agent to say which models it has.
const LIST_WAIT: Duration = Duration::from_secs(10);

/// An agent that couldn't say is let be for this long.
const ASKED_AGAIN_AFTER: Duration = Duration::from_secs(5 * 60);

/// `None`: a chat outside projects.
pub(crate) fn seat(thread: &Thread) -> Option<Seat> {
    Some(match thread.role? {
        ThreadRole::Coordinator => Seat::Coordinator,
        ThreadRole::Thread { .. } => Seat::Threads,
    })
}

impl Core {
    /// The agent of `project`'s new threads: the picked one, whether it is
    /// set up or not (another one never does the work unasked), else the
    /// coordinator's, else `otherwise`.
    pub(crate) fn threads_agent(&self, project: &Project, otherwise: HarnessId) -> HarnessId {
        if let Some(picked) = &project.defaults.agent {
            return picked.clone();
        }
        let coordinator = self.coordinator_of(&project.id);
        let coordinator = coordinator.and_then(|id| self.load_thread(&id).ok());
        coordinator.map_or(otherwise, |thread| thread.harness)
    }

    /// The model `thread` has with `harness` by its project, going by what
    /// that agent was last heard to offer: `Some(None)` is the agent's own.
    /// `None`: it isn't in a project, or that can't be told before the agent
    /// said which it has.
    pub(crate) fn projects_model(
        &self,
        thread: &Thread,
        harness: &HarnessId,
    ) -> Option<Option<String>> {
        let seat = seat(thread)?;
        let project = self.project(&thread.project_id).ok()?;
        self.model_in(&project.defaults, seat, harness)
    }

    fn model_in(
        &self,
        defaults: &ProjectDefaults,
        seat: Seat,
        harness: &HarnessId,
    ) -> Option<Option<String>> {
        let models = lock(&self.models);
        let offers = models.get(harness.as_str());
        let offers = offers.map(Vec::as_slice).unwrap_or_default();
        let model = defaults.model_for(seat, harness, offers);
        if model.is_none() && offers.is_empty() && has_automatic(harness) {
            return None;
        }
        // Where the project has no say it is what any other chat begins with.
        Some(model.or_else(|| crate::thread_defaults(&self.config(), harness).0))
    }

    /// The new `thread`, whose part in `project` is known by now, runs on
    /// what the project has for it.
    pub(crate) fn seat_new(&self, project: &Project, thread: &mut Thread) {
        let model =
            seat(thread).and_then(|seat| self.model_in(&project.defaults, seat, &thread.harness));
        if let Some(model) = model {
            thread.model = model;
        }
    }

    /// Asks `thread`'s agent which models it has, if that is needed to know
    /// what the project has for it. Not when it has said so, in a chat or
    /// before, nor when it just couldn't.
    pub(crate) async fn know_models_for(self: &Arc<Self>, thread: &Thread) {
        let follows = seat(thread).is_some() && !thread.own_model;
        let agent = thread.harness.clone();
        let is_known = || lock(&self.models).contains_key(agent.as_str());
        if !follows || !has_automatic(&agent) || is_known() {
            return;
        }
        let asked = lock(&self.models_asked).insert(agent.0.clone(), Instant::now());
        if asked.is_some_and(|at| at.elapsed() < ASKED_AGAIN_AFTER) {
            return;
        }
        let (core, asks) = (self.clone(), agent.clone());
        let asked = tokio::spawn(async move { core.list_models(&asks, false).await });
        // An agent that doesn't say runs on what the thread has. (What it
        // says later counts the next time.)
        let _ = tokio::time::timeout(LIST_WAIT, asked).await;
    }

    /// The person picks a chat's model. In the coordinator's chat that is the
    /// project's setting; in a thread it is the thread's own, and `None` has
    /// it follow the project again.
    pub(crate) async fn set_model(
        self: &Arc<Self>,
        id: &ThreadId,
        model: Option<String>,
        agent: Option<HarnessId>,
    ) -> CoreResult<Response> {
        let thread = self.load_thread(id)?;
        if agent.as_ref().is_some_and(|a| *a != thread.harness) {
            return Err(another_agent());
        }
        let own_model = match seat(&thread) {
            Some(Seat::Coordinator) => {
                self.pick_for_coordinator(&thread, model.clone())?;
                false
            }
            Some(Seat::Threads) => model.is_some(),
            None => false,
        };
        let (model, agent) = match self.projects_model(&thread, &thread.harness) {
            // What the project has is for the agent the chat had a moment ago.
            Some(projects) if model.is_none() => (projects, Some(thread.harness)),
            _ => (model, agent),
        };
        self.thread_call(id, |reply| ThreadCmd::SetModel {
            model,
            own_model,
            agent,
            reply,
        })
        .await
    }

    /// The person picks another agent for a chat, maybe with a model. One that
    /// works there is stopped, unless it is `only_at_rest`.
    pub(crate) async fn set_agent(
        self: &Arc<Self>,
        id: &ThreadId,
        harness: HarnessId,
        model: Option<String>,
        effort: Option<String>,
        only_at_rest: bool,
    ) -> CoreResult<Response> {
        let (picked, to) = (model.clone(), harness.clone());
        let set = self.thread_call(id, |reply| ThreadCmd::SetHarness {
            harness,
            model,
            effort,
            only_at_rest,
            reply,
        });
        let set = set.await?;
        if let (Response::Thread { thread }, Some(_)) = (&set, &picked)
            && seat(thread) == Some(Seat::Coordinator)
            // (Another was picked meanwhile.)
            && thread.harness == to
        {
            self.pick_for_coordinator(thread, picked)?;
        }
        Ok(set)
    }

    fn pick_for_coordinator(&self, thread: &Thread, model: Option<String>) -> CoreResult<()> {
        let mut project = self.project(&thread.project_id)?;
        let agent = &thread.harness;
        (project.defaults).pick(Seat::Coordinator, agent, model, Some(agent));
        self.commit(vec![Event::ProjectUpdated { project }])?;
        Ok(())
    }

    /// `thread`'s agent refused the model it has, and stays on `now`: that
    /// takes the pick back. (A thread that follows its project leaves the
    /// project's pick alone, and asks for it again when it starts.)
    pub(crate) fn stays_on_model(&self, thread: &mut Thread, now: String) -> CoreResult<()> {
        let agent = thread.harness.clone();
        if seat(thread) == Some(Seat::Coordinator) && thread.model.is_some() {
            let mut without = self.project(&thread.project_id)?.defaults;
            if without.picked(Seat::Coordinator, &agent) == thread.model.as_deref() {
                without.pick(Seat::Coordinator, &agent, None, Some(&agent));
                let automatic = self.model_in(&without, Seat::Coordinator, &agent);
                let model =
                    Some(now.clone()).filter(|now| automatic.flatten().as_ref() != Some(now));
                self.pick_for_coordinator(thread, model)?;
            }
        }
        thread.model = Some(now);
        if self.projects_model(thread, &agent).as_ref() == Some(&thread.model) {
            thread.own_model = false;
        }
        Ok(())
    }

    pub(crate) async fn set_project_defaults(
        self: &Arc<Self>,
        id: &ProjectId,
        defaults: ProjectDefaults,
    ) -> CoreResult<Response> {
        let mut project = self
            .with_store(|s| s.project(id))?
            .ok_or_else(|| ErrorBody::new(ErrorCode::NotFound, "project not found"))?;
        let before = std::mem::replace(&mut project.defaults, defaults);
        if before.worktree != project.defaults.worktree {
            self.follow_defaults(&mut project);
        }
        self.commit(vec![Event::ProjectUpdated {
            project: project.clone(),
        }])?;
        let coordinator = self.coordinator_of(id);
        if let Some(chat) = coordinator.and_then(|id| self.load_thread(&id).ok()) {
            let picked = |d: &ProjectDefaults| {
                let picked = d.picked(Seat::Coordinator, &chat.harness);
                picked.map(str::to_owned)
            };
            if picked(&before) != picked(&project.defaults) {
                let model = self.model_in(&project.defaults, Seat::Coordinator, &chat.harness);
                let model = model.flatten();
                self.thread_call(&chat.id, |reply| ThreadCmd::SetModel {
                    model,
                    own_model: false,
                    agent: Some(chat.harness.clone()),
                    reply,
                })
                .await?;
            }
        }
        Ok(Response::Project { project })
    }
}
