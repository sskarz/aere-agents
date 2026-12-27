// Added for Aere Agents.
//! What a coordinator proposes, and the person starts from its card.

use super::{Caller, Core, Done, blocking, number, place_apart, plain};
use crate::agent_limits::{one_line, writer};
use crate::projects::{plan_body, plan_on};
use crate::thread::{Outgoing, ThreadCmd};
use crate::{CoreResult, internal, lock};
use aere_tools::answer::threads::{self as words, Problem};
use aere_tools::{Planned, Refusal, limits};
use aere_wire::PlanStep;
use loft_protocol::{
    ErrorBody, ErrorCode, Event, HarnessId, Item, ItemId, MessageFrom, Project, ProjectId,
    Response, StartedBy, Thread, ThreadId,
};
use loft_store::now_ms;
use std::path::PathBuf;
use std::sync::Arc;

/// A plan's card, and what is on it.
struct Plan {
    item: Item,
    steps: Vec<PlanStep>,
}

impl Core {
    pub(super) async fn propose(self: &Arc<Self>, caller: &Caller, planned: Vec<Planned>) -> Done {
        let is_set_up = |one: &&Planned| !self.is_set_up(&HarnessId(one.agent.name().to_owned()));
        if let Some(one) = planned.iter().find(is_set_up) {
            return Err(Problem::AgentNotSetUp(one.agent).into());
        }
        let count = planned.len();
        let step = |one: Planned| PlanStep {
            agent: one.agent.name().to_owned(),
            title: one_line(&plain(&one.title), limits::PLANNED_TITLE),
            task: plain(&one.task),
            started: None,
        };
        let steps = planned.into_iter().map(step).collect();
        let shown = self.thread_call(&caller.me.id, |reply| ThreadCmd::PlanCard { steps, reply });
        shown.await.map_err(super::trouble)?;
        Ok(words::proposed(count))
    }

    fn plan(&self, chat: &ThreadId, card: &ItemId) -> CoreResult<Plan> {
        let item = self.with_store(|s| s.item(chat, card))?;
        let plan = item.and_then(|item| {
            let steps = plan_on(&item.body)?;
            Some(Plan { item, steps })
        });
        plan.ok_or_else(|| ErrorBody::new(ErrorCode::NotFound, "that plan isn't there (any more)"))
    }

    /// The person pressed Start on a plan's card. The words are still the
    /// coordinator's, and its threads have no more rights than it has.
    pub(crate) async fn start_planned(
        self: &Arc<Self>,
        project: &ProjectId,
        card: &ItemId,
        step: Option<usize>,
    ) -> CoreResult<Response> {
        let gone = || ErrorBody::new(ErrorCode::NotFound, "the project has no coordinator");
        let me = self.load_thread(&self.coordinator_of(project).ok_or_else(gone)?)?;
        let project = self.project(project)?;
        let root = PathBuf::from(&project.root_path);
        let has_commits = blocking(move || Ok(loft_git::has_commits(&root))).await;
        let has_commits = has_commits.unwrap_or(false);
        let steps = self.plan(&me.id, card)?.steps;
        let chosen = match step {
            Some(at) if at >= steps.len() => {
                return Err(ErrorBody::new(
                    ErrorCode::BadRequest,
                    "the plan ends before that",
                ));
            }
            Some(at) => at..at + 1,
            None => 0..steps.len(),
        };

        let mut starting = tokio::task::JoinSet::new();
        let mut wrong = None;
        for at in chosen {
            match self.create_planned(&project, &me, card, at, has_commits) {
                Ok(None) => {}
                Ok(Some(thread)) => {
                    let (core, card) = (self.clone(), card.clone());
                    let chat = me.id.clone();
                    starting.spawn(async move {
                        let begun = core.begin_waiting(&thread.id).await;
                        if begun.is_err() {
                            core.take_back(&chat, &card, at, &thread).await;
                        }
                        begun
                    });
                }
                Err(err) => wrong = wrong.or(Some(err)),
            }
        }
        if starting.is_empty() && wrong.is_none() {
            return Err(ErrorBody::new(
                ErrorCode::Conflict,
                "That is started already.",
            ));
        }
        while let Some(begun) = starting.join_next().await {
            let begun = begun.map_err(internal).and_then(|begun| begun);
            wrong = wrong.or(begun.err());
        }
        wrong.map_or(Ok(Response::Ok), Err)
    }

    /// The thread, its first message and the card that names it are written
    /// down in one stroke. `None`: there is one for this step.
    fn create_planned(
        &self,
        project: &Project,
        me: &Thread,
        card: &ItemId,
        at: usize,
        has_commits: bool,
    ) -> CoreResult<Option<Thread>> {
        let mut steps = self.plan(&me.id, card)?.steps.into_iter();
        let Some(step) = steps.nth(at).filter(|step| step.started.is_none()) else {
            return Ok(None);
        };
        let harness = HarnessId(step.agent);
        if !self.is_set_up(&harness) {
            let name = crate::forks::harness_display(&harness);
            let why = format!("{name} isn't set up on this computer.");
            return Err(ErrorBody::new(ErrorCode::Harness, why));
        }
        let mut thread = self.new_thread(ThreadId::new(), project, harness, Some(step.title))?;
        place_apart(&mut thread, None, has_commits);
        self.hold_to(&mut thread, me);
        let message = Outgoing {
            text: step.task,
            attachments: Vec::new(),
            from: Some(MessageFrom::Coordinator),
            most: Some(writer(me)),
        };
        let mut is_there = false;
        let marked = |thread: &Thread| {
            let named = number(thread).to_string();
            // (Nobody else starts one meanwhile: a second press waits here.)
            let mut plan = self.plan(&me.id, card).map_err(super::trouble)?;
            is_there = plan.steps.get(at).is_none_or(|step| step.started.is_some());
            if is_there {
                return Err(Refusal(String::new()));
            }
            plan.steps[at].started = Some(named);
            Ok(vec![plan.changed().map_err(super::trouble)?])
        };
        let created = self.create_with_message(&mut thread, message, StartedBy::Plan, marked);
        match created {
            Ok(()) => Ok(Some(thread)),
            Err(_) if is_there => Ok(None),
            Err(why) => Err(ErrorBody::new(ErrorCode::Conflict, why.0)),
        }
    }

    /// `thread` couldn't begin: the person can press Start again.
    async fn take_back(
        self: &Arc<Self>,
        chat: &ThreadId,
        card: &ItemId,
        at: usize,
        thread: &Thread,
    ) {
        if let Err(err) = self.delete_thread(&thread.id).await {
            tracing::warn!(thread = %thread.id, err = %err.message, "it wasn't deleted");
            return;
        }
        let _starting = lock(&self.starting_threads);
        let freed = self.plan(chat, card).and_then(|mut plan| {
            let step = plan.steps.get_mut(at);
            if let Some(step) = step.filter(|s| s.started == Some(number(thread).to_string())) {
                step.started = None;
            }
            self.commit(vec![plan.changed()?])
        });
        if let Err(err) = freed {
            tracing::warn!(err = %err.message, "a plan still names a thread that is gone");
        }
    }
}

impl Plan {
    fn changed(self) -> CoreResult<Event> {
        let item = Item {
            body: plan_body(&self.item.id, self.steps)?,
            updated_at_ms: now_ms(),
            ..self.item
        };
        Ok(Event::ItemUpserted { item })
    }
}
