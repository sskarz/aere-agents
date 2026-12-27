// Added for Aere Agents.
//! What a coordinator proposes, and the person starts from its card.

use super::{Caller, Core, Done, blocking, number, place_apart, plain};
use crate::agent_limits::{has_more, one_line, thread_level, writer};
use crate::projects::{MAX_PLANS, Plan, plan_body, plan_on};
use crate::thread::{Outgoing, ThreadCmd};
use crate::{CoreResult, internal};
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
pub(crate) struct Card {
    item: Item,
    plan: Plan,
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
        let plan = Plan {
            steps: planned.into_iter().map(step).collect(),
            by: writer(&caller.me),
        };
        let shown = self.thread_call(&caller.me.id, |reply| ThreadCmd::PlanCard { plan, reply });
        shown.await.map_err(|err| match err.code {
            ErrorCode::Conflict => Refusal(format!(
                "You proposed {MAX_PLANS} plans since the person last wrote. Wait until they press Start or write."
            )),
            _ => super::trouble(err),
        })?;
        Ok(words::proposed(count))
    }

    pub(crate) fn plan(&self, chat: &ThreadId, card: &ItemId) -> CoreResult<Card> {
        let item = self.with_store(|s| s.item(chat, card))?;
        let card = item.and_then(|item| {
            let plan = plan_on(&item.body)?;
            Some(Card { item, plan })
        });
        card.ok_or_else(|| ErrorBody::new(ErrorCode::NotFound, "that plan isn't there (any more)"))
    }

    /// The person pressed Start on a plan's card. The words are still the
    /// coordinator's, and its threads have no more rights than it has, nor
    /// than it had when it wrote them.
    pub(crate) async fn start_planned(
        self: &Arc<Self>,
        project: &ProjectId,
        card: &ItemId,
        step: Option<usize>,
    ) -> CoreResult<Response> {
        let gone = || ErrorBody::new(ErrorCode::NotFound, "the project has no coordinator");
        let chat = self.coordinator_of(project).ok_or_else(gone)?;
        let project = self.project(project)?;
        let root = PathBuf::from(&project.root_path);
        let has_commits = blocking(move || Ok(loft_git::has_commits(&root))).await;
        let has_commits = has_commits.unwrap_or(false);
        // (Its mode, as it is now.)
        let me = self.load_thread(&chat)?;
        let steps = self.plan(&me.id, card)?.plan.steps;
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
            let created = self
                .plan(&me.id, card)
                .and_then(|there| self.create_planned(&project, &me, &there, at, has_commits));
            match created {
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
    /// down in one stroke. `None`: there is one for this step, on the card
    /// as it was `seen` or by now.
    pub(crate) fn create_planned(
        &self,
        project: &Project,
        me: &Thread,
        seen: &Card,
        at: usize,
        has_commits: bool,
    ) -> CoreResult<Option<Thread>> {
        let Plan { steps, by } = &seen.plan;
        let Some(step) = steps.get(at).filter(|step| step.started.is_none()) else {
            return Ok(None);
        };
        let (step, by) = (step.clone(), by.clone());
        let harness = HarnessId(step.agent);
        if !self.is_set_up(&harness) {
            let name = crate::forks::harness_display(&harness);
            let why = format!("{name} isn't set up on this computer.");
            return Err(ErrorBody::new(ErrorCode::Harness, why));
        }
        let mut thread = self.new_thread(ThreadId::new(), project, harness, Some(step.title))?;
        place_apart(&mut thread, None, has_commits);
        self.hold_to(&mut thread, me);
        if has_more(&thread, &by) {
            let most = thread_level(by.mode).min(thread_level(me.permission_mode));
            thread.permission_mode = Some(most.min(thread_level(thread.permission_mode)));
            thread.mode_id = None;
            thread.mode_unsure = false;
        }
        let message = Outgoing {
            text: step.task,
            attachments: Vec::new(),
            from: Some(MessageFrom::Coordinator),
            most: Some(by),
            may_answer: false,
        };
        let mut is_there = false;
        let marked = |thread: &Thread| {
            let named = number(thread).to_string();
            // (Nobody else starts one meanwhile: a second press waits here.)
            let mut card = self.plan(&me.id, &seen.item.id)?;
            let step = card.plan.steps.get_mut(at);
            let Some(step) = step.filter(|step| step.started.is_none()) else {
                is_there = true;
                return Err(internal("it has a thread"));
            };
            step.started = Some(named);
            Ok(vec![card.changed()?])
        };
        let created = self.create_with_message(&mut thread, message, StartedBy::Plan, marked);
        match created {
            Ok(()) => Ok(Some(thread)),
            Err(_) if is_there => Ok(None),
            Err(why) => Err(why),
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
        // Put away it never begins, so the step is free from then on. In two
        // strokes one of them could be left out.
        let freed = || {
            let mut card = self.plan(chat, card).ok()?;
            let step = card.plan.steps.get_mut(at)?;
            step.started = None;
            card.changed().ok()
        };
        let away = self.archive_and(&thread.id, true, || freed().into_iter().collect());
        let gone = match away.await {
            Ok(_) => self.delete_thread(&thread.id).await,
            Err(err) => Err(err),
        };
        if let Err(err) = gone {
            tracing::warn!(thread = %thread.id, err = %err.message, "it wasn't deleted");
        }
    }
}

impl Card {
    fn changed(self) -> CoreResult<Event> {
        let item = Item {
            body: plan_body(&self.item.id, &self.plan)?,
            updated_at_ms: now_ms(),
            ..self.item
        };
        Ok(Event::ItemUpserted { item })
    }
}
