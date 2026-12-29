// Changed for Aere Agents: new here.
//! Deleting at once, with Undo for a while: what this window deleted, how it comes back, and what is shown in its place.

use super::{AppStore, StoreEvent};
use crate::workspace::deleting::words::{self, Called, Line};
use gpui_kit::Context;
use loft_protocol::{
    Deletion, DeletionId, Doomed, ErrorBody, ErrorCode, Event, EventEnvelope, ProjectId, Request,
    Response, Takes, Thread, ThreadId, Topic,
};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;
use web_time::Instant;

/// So many deletions of this window are known, for what is said of them once Undo is over.
const KNOWN: usize = 100;

/// What is to go, what it is called, and what goes with it.
#[derive(Debug, Clone)]
pub struct Going {
    pub what: Doomed,
    pub called: Called,
    pub takes: Takes,
}

impl Going {
    /// Whether the person is asked first: only when there is something Undo doesn't bring back.
    fn asks(&self) -> bool {
        let loses = &self.takes.loses;
        let is_project = matches!(self.what, Doomed::Project { .. });
        loses.asks() || is_project && !loses.copies.is_empty()
    }
}

/// What this window deleted and can still bring back.
#[derive(Debug, Clone)]
pub struct Gone {
    ids: Vec<DeletionId>,
    what: Vec<Doomed>,
    pub line: Line,
    pub until: Instant,
    /// Threads' copies that are kept: where they are as long as Undo is there.
    pub copies: Vec<PathBuf>,
    /// What this window showed before, if any of it goes.
    was: Option<Shown>,
}

impl Gone {
    /// Whose line it is, for as long as it is there.
    pub fn id(&self) -> &DeletionId {
        &self.ids[0]
    }

    fn has(&self, thread: &Thread) -> bool {
        self.what.iter().any(|what| match what {
            Doomed::Thread { thread_id } => thread_id == &thread.id,
            Doomed::Coordinator { project_id } => {
                thread.is_coordinator() && project_id == &thread.project_id
            }
            Doomed::Project { project_id } => project_id == &thread.project_id,
        })
    }
}

/// What a window shows, and which of that goes.
#[derive(Debug, Clone)]
struct Shown {
    selected: Option<ThreadId>,
    layout: Vec<Vec<ThreadId>>,
    going: Vec<ThreadId>,
}

/// What this window deleted, and what comes back to it.
#[derive(Default)]
pub(super) struct Deleting {
    /// The last one at the end.
    gone: Vec<Gone>,
    known: Vec<DeletionId>,
    /// What was shown, once all of it that comes back is there.
    returns: Option<Shown>,
}

type Answer = Result<Response, ErrorBody>;

impl AppStore {
    /// What can still be brought back here, the last one at the end.
    pub fn gone(&self) -> &[Gone] {
        &self.deleting.gone
    }

    /// Deletes at once. The person is asked first (`StoreEvent::AskDelete`) where Undo wouldn't bring everything back.
    pub fn delete(&mut self, what: Vec<Doomed>, cx: &mut Context<Self>) {
        let going: Vec<_> = (what.into_iter())
            .filter_map(|what| {
                let called = self.called(&what)?;
                let takes = Takes::default();
                Some(Going {
                    what,
                    called,
                    takes,
                })
            })
            .collect();
        let look = |one: &Going| Request::LookAtDelete {
            what: one.what.clone(),
        };
        let look = going.iter().map(look).collect();
        self.ask_all(look, cx, move |store, answers, cx| {
            let mut there = Vec::new();
            for (mut one, answer) in going.into_iter().zip(answers) {
                match answer {
                    Ok(Response::Takes { takes }) => {
                        one.takes = takes;
                        there.push(one);
                    }
                    Ok(_) => {}
                    Err(err) => store.say_unless_gone(err, cx),
                }
            }
            if there.iter().any(Going::asks) {
                cx.emit(StoreEvent::AskDelete { going: there });
            } else {
                store.delete_told(there, true, cx);
            }
        });
    }

    /// The person knows what goes with it, if there is anything to know.
    pub fn delete_told(&mut self, going: Vec<Going>, keep_copies: bool, cx: &mut Context<Self>) {
        if going.is_empty() {
            return;
        }
        let was = self.shows_of(&going);
        let delete = |one: &Going| Request::Delete {
            what: one.what.clone(),
            told: one.takes.loses.clone(),
            keep_copies,
        };
        let delete = going.iter().map(delete).collect();
        self.ask_all(delete, cx, move |store, answers, cx| {
            let (mut gone, mut again) = (Vec::new(), Vec::new());
            for (mut one, answer) in going.into_iter().zip(answers) {
                match answer {
                    Ok(Response::Deletion { deletion }) => gone.push((one, deletion)),
                    // There is more to lose than the person was told.
                    Ok(Response::Takes { takes }) => {
                        one.takes = takes;
                        again.push(one);
                    }
                    Ok(_) => {}
                    Err(err) => store.say_unless_gone(err, cx),
                }
            }
            store.note_gone(gone, keep_copies, was, cx);
            if !again.is_empty() {
                cx.emit(StoreEvent::AskDelete { going: again });
            }
        });
    }

    fn note_gone(
        &mut self,
        gone: Vec<(Going, Deletion)>,
        keep_copies: bool,
        was: Option<Shown>,
        cx: &mut Context<Self>,
    ) {
        let undo_ms = gone.iter().map(|(_, deletion)| deletion.undo_ms).min();
        let Some(undo_ms) = undo_ms else {
            return;
        };
        let is_kept = |copy: &&loft_protocol::UnsavedCopy| keep_copies || copy.always_kept;
        let mut keepers: Vec<_> = (gone.iter())
            .flat_map(|(_, deletion)| deletion.keepers.clone())
            .collect();
        keepers.dedup();
        let copies_kept = gone.iter().map(|(_, deletion)| deletion.copies_kept).sum();
        let called: Vec<_> = gone.iter().map(|(one, _)| one.called.clone()).collect();
        let copies = gone.iter().flat_map(|(one, _)| &one.takes.loses.copies);
        let copies = copies.filter(is_kept).map(|copy| copy.path.clone().into());
        let entry = Gone {
            line: words::line(&called, copies_kept, &keepers),
            until: cx.background_executor().now() + Duration::from_millis(undo_ms),
            copies: copies.collect(),
            was,
            ids: gone
                .iter()
                .map(|(_, deletion)| deletion.id.clone())
                .collect(),
            what: gone.iter().map(|(one, _)| one.what.clone()).collect(),
        };
        let deleting = &mut self.deleting;
        deleting.known.extend(entry.ids.iter().cloned());
        let over = deleting.known.len().saturating_sub(KNOWN);
        deleting.known.drain(..over);
        // The new chat is what was asked for.
        if let [Doomed::Coordinator { project_id }] = &entry.what[..] {
            let project_id = project_id.clone();
            self.open_new_coordinator(project_id, None, cx);
        }
        self.deleting.gone.push(entry);
        cx.notify();
    }

    /// Back it comes, with its place in this window.
    pub fn undo_delete(&mut self, id: &DeletionId, cx: &mut Context<Self>) {
        let Some(at) = self.deleting.gone.iter().position(|gone| gone.id() == id) else {
            return;
        };
        let gone = self.deleting.gone.remove(at);
        cx.notify();
        self.deleting.returns = gone.was;
        let undo = gone.ids.into_iter().map(|id| Request::UndoDelete { id });
        self.ask_all(undo.collect(), cx, |store, answers, cx| {
            let mut problem = None;
            for answer in answers {
                match answer {
                    Err(err) if err.code == ErrorCode::NotFound => {
                        problem = Some(Ok("Already deleted".to_owned()));
                    }
                    Err(err) => problem = Some(Err(err)),
                    Ok(_) => {}
                }
            }
            if let Some(problem) = problem {
                store.deleting.returns = None;
                store.notify_result(problem, cx);
            }
            store.show_what_returned(cx);
        });
    }

    /// The time for Undo is over.
    pub fn let_deletions_go(&mut self, now: Instant, cx: &mut Context<Self>) {
        let before = self.deleting.gone.len();
        self.deleting.gone.retain(|gone| gone.until > now);
        if self.deleting.gone.len() != before {
            cx.notify();
        }
    }

    /// Whether this window deleted that.
    fn knows_deletion(&self, id: &DeletionId) -> bool {
        self.deleting.known.contains(id)
    }

    fn called(&self, what: &Doomed) -> Option<Called> {
        let agent = |thread: &Thread| crate::workspace::harness_name(&thread.harness).to_owned();
        Some(match what {
            Doomed::Thread { thread_id } => {
                let thread = self.workspace.thread(thread_id)?;
                match self.chats_projects().contains(&thread.project_id) {
                    true => Called::Chat {
                        title: thread.title.clone(),
                        agent: agent(thread),
                    },
                    false => Called::Thread {
                        number: thread.number(),
                        agent: agent(thread),
                    },
                }
            }
            Doomed::Coordinator { project_id } => Called::Coordinator {
                agent: agent(self.coordinator(project_id)?),
            },
            Doomed::Project { project_id } => {
                let mut projects = self.workspace.projects.iter();
                let project = projects.find(|p| &p.id == project_id)?;
                Called::Project {
                    name: project.name.clone(),
                }
            }
        })
    }

    /// Each of these, and what was answered to them all.
    fn ask_all(
        &mut self,
        requests: Vec<Request>,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Vec<Answer>, &mut Context<Self>) + 'static,
    ) {
        if requests.is_empty() {
            return;
        }
        let answers: Rc<RefCell<Vec<Option<Answer>>>> = Rc::default();
        answers.borrow_mut().resize_with(requests.len(), || None);
        let then = Rc::new(RefCell::new(Some(then)));
        for (at, request) in requests.into_iter().enumerate() {
            let (answers, then) = (answers.clone(), then.clone());
            self.request_result(request, cx, move |store, answer, cx| {
                answers.borrow_mut()[at] = Some(answer);
                if answers.borrow().iter().any(Option::is_none) {
                    return;
                }
                let all = std::mem::take(&mut *answers.borrow_mut());
                let then = then.borrow_mut().take();
                if let Some(then) = then {
                    then(store, all.into_iter().flatten().collect(), cx);
                }
            });
        }
    }

    /// It is gone already: that is what was wanted.
    fn say_unless_gone(&mut self, err: ErrorBody, cx: &mut Context<Self>) {
        if err.code != ErrorCode::NotFound {
            self.notify_result(Err(err), cx);
        }
    }

    fn shows_of(&self, going: &[Going]) -> Option<Shown> {
        let goes = |id: &ThreadId| {
            let thread = self.workspace.thread(id);
            going.iter().any(|one| match &one.what {
                Doomed::Thread { thread_id } => thread_id == id,
                // (Its page changes its chat by itself, there and back.)
                Doomed::Coordinator { .. } => false,
                Doomed::Project { project_id } => {
                    thread.is_some_and(|t| &t.project_id == project_id)
                }
            })
        };
        let going: Vec<_> = self.panes().into_iter().filter(goes).collect();
        (!going.is_empty()).then(|| Shown {
            selected: self.selected.clone(),
            layout: self.layout.clone(),
            going,
        })
    }

    // -- what the engine says --------------------------------------------------

    /// Something is about to leave the list, which still has it.
    pub(super) fn is_leaving(&mut self, event: &EventEnvelope, cx: &mut Context<Self>) {
        if event.seq <= self.workspace.seq {
            return;
        }
        match &event.event {
            Event::ThreadAside { thread_id } | Event::ThreadDeleted { thread_id } => {
                let is_final = matches!(event.event, Event::ThreadDeleted { .. });
                crate::attention::withdraw(thread_id.as_str(), cx);
                let page = (self.workspace.thread(thread_id))
                    .filter(|t| t.is_coordinator() && self.pane_at(thread_id).is_some())
                    .map(|t| t.project_id.clone());
                // A project's page stays: another chat is on it.
                if let Some(project_id) = page {
                    self.open_new_coordinator(project_id, Some((thread_id.clone(), is_final)), cx);
                } else if is_final {
                    self.forget_thread(thread_id, cx);
                } else {
                    self.show_another(thread_id, cx);
                }
            }
            Event::ProjectAside { project_id } | Event::ProjectRemoved { project_id } => {
                let is_final = matches!(event.event, Event::ProjectRemoved { .. });
                let threads = self.workspace.threads.iter();
                let of_it = threads.filter(|t| &t.project_id == project_id);
                let threads: Vec<_> = of_it.map(|t| t.id.clone()).collect();
                self.leave(&threads, cx);
                for thread in &threads {
                    crate::attention::withdraw(thread.as_str(), cx);
                    if is_final {
                        self.forget_thread(thread, cx);
                    }
                }
                if is_final && self.pinned_projects.iter().any(|p| p == project_id) {
                    self.pinned_projects.retain(|p| p != project_id);
                    self.save_sidebar();
                }
            }
            _ => {}
        }
    }

    /// Something is on the list again, or there is something to say.
    pub(super) fn hear_of_deletions(&mut self, event: &Event, cx: &mut Context<Self>) {
        match event {
            Event::ThreadBack { thread } => {
                // (Undo was pressed somewhere else.)
                self.deleting.gone.retain(|gone| !gone.has(thread));
                self.watch_again(&thread.id);
                self.note_unread(thread, cx);
                self.show_what_returned(cx);
                self.refresh_badge();
                cx.notify();
            }
            Event::ProjectBack { .. } => self.show_what_returned(cx),
            Event::ThreadAside { .. } | Event::ProjectAside { .. } => self.refresh_badge(),
            Event::DeleteSettled {
                id,
                text,
                is_problem,
            } => {
                let is_ours = match id {
                    Some(id) => self.knows_deletion(id),
                    // From before this start of the engine: one window says it.
                    None => crate::windows::speaks(cx.entity_id(), self.remote(), cx),
                };
                if is_ours {
                    cx.emit(StoreEvent::Notify {
                        message: text.clone(),
                        error: *is_problem,
                    });
                }
            }
            _ => {}
        }
    }

    /// What was said while it was away isn't known here.
    fn watch_again(&mut self, thread_id: &ThreadId) {
        if !self.threads.contains_key(thread_id) {
            return;
        }
        let Some(client) = &self.client else {
            return;
        };
        self.subs.retain(|sub, id| {
            let is_other = id != thread_id;
            if !is_other {
                client.unsubscribe(*sub);
            }
            is_other
        });
        if self.ws_ready {
            let sub = client.subscribe(Topic::Thread(thread_id.clone()));
            self.subs.insert(sub, thread_id.clone());
        }
    }

    /// The window shows again what it did before the deletion that is taken back, as soon as all of it is there.
    fn show_what_returned(&mut self, cx: &mut Context<Self>) {
        let is_there = |id: &ThreadId| self.workspace.thread(id).is_some();
        let returns = &mut self.deleting.returns;
        let Some(was) = returns.take_if(|was| was.going.iter().all(is_there)) else {
            return;
        };
        let had: Vec<_> = was.layout.iter().flatten().cloned().collect();
        // Nothing else was opened beside it meanwhile: the panes are what they were.
        if had.len() > 1 && self.panes().iter().all(|id| had.contains(id)) {
            let mut layout = was.layout;
            for column in &mut layout {
                column.retain(|id| self.workspace.thread(id).is_some());
            }
            layout.retain(|column| !column.is_empty());
            for id in layout.iter().flatten() {
                self.ensure_thread(id, cx);
            }
            self.layout = layout;
            if let Some(id) = was.selected.filter(|id| self.pane_at(id).is_some()) {
                self.select_thread(id, cx);
            }
        } else {
            let focus = was.selected.filter(|id| was.going.contains(id));
            match focus {
                Some(id) => self.select_thread(id, cx),
                None => self.open_pane(was.going[0].clone(), cx),
            }
        }
        cx.notify();
    }

    /// None of these are shown any more: what is left stays, or the chat used last comes.
    fn leave(&mut self, threads: &[ThreadId], cx: &mut Context<Self>) {
        let had = self
            .selected
            .as_ref()
            .is_some_and(|id| threads.contains(id));
        let next = self.last_chat(None).filter(|id| !threads.contains(id));
        for id in threads {
            self.take_pane(id);
        }
        if had {
            self.selected = self.panes().first().cloned();
            if self.selected.is_none() {
                match next {
                    Some(id) => self.select_thread(id, cx),
                    None => self.new_chat(None, cx),
                }
            }
        }
        cx.notify();
    }

    /// The project's page, with the coordinator chat it has now. With `instead` it takes the place of that one, wherever this window shows it
    /// (`true`: that one is gone for good, and what was typed in it comes along).
    fn open_new_coordinator(
        &mut self,
        project_id: ProjectId,
        instead: Option<(ThreadId, bool)>,
        cx: &mut Context<Self>,
    ) {
        let revision = self.selection_revision;
        let open = Request::OpenCoordinator {
            project_id,
            harness: self.default_harness.clone(),
        };
        self.request_result(open, cx, move |store, answer, cx| {
            let thread = match answer {
                Ok(Response::Thread { thread }) => Some(thread.id),
                _ => None,
            };
            let Some((old, is_final)) = instead else {
                if let Some(id) = thread
                    && store.selection_revision == revision
                {
                    store.select_thread(id, cx);
                }
                return;
            };
            // (It came back meanwhile, or the page is another's by now.)
            let is_back = store.workspace.thread(&old).is_some();
            if let Some((column, row)) = store.pane_at(&old).filter(|_| !is_back) {
                let had_focus = store.selected.as_ref() == Some(&old);
                match thread.filter(|new| store.pane_at(new).is_none()) {
                    Some(new) => {
                        store.ensure_thread(&new, cx);
                        store.layout[column][row] = new.clone();
                        if had_focus {
                            store.select_thread(new.clone(), cx);
                        }
                        if is_final {
                            let from = old.clone();
                            cx.emit(StoreEvent::TypedMeanwhile { from, to: new });
                        }
                    }
                    None => store.leave(std::slice::from_ref(&old), cx),
                }
            }
            if is_final && !is_back {
                store.forget_thread(&old, cx);
            }
            cx.notify();
        });
    }
}
