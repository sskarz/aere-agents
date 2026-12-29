// Changed for Aere Agents: new here.
//! Deleting at once, with Undo for a while: what this window deleted, how it comes back, and what is shown in its place.

use super::{AppStore, StoreEvent};
use crate::command_text::words_on_a_line;
use crate::workspace::deleting::words::{self, Called, Line};
use gpui_kit::Context;
use loft_protocol::{
    Deletion, DeletionId, Doomed, ErrorBody, ErrorCode, Event, EventEnvelope, ProjectId, Request,
    Response, Takes, Thread, ThreadId, ThreadStatus, Topic,
};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;
use web_time::Instant;

/// So many deletions of this window are known, for what is said of them once Undo is over.
const KNOWN: usize = 100;
/// So much is said of what couldn't be deleted.
const SAID: usize = 800;

/// What is to go, what it is called, and what goes with it.
#[derive(Debug, Clone)]
pub struct Going {
    pub what: Doomed,
    /// The chat that goes, if it is one.
    chat: Option<ThreadId>,
    pub called: Called,
    pub takes: Takes,
}

impl Going {
    /// Whether the person is asked first: only when there is something Undo doesn't bring back.
    fn asks(&self) -> bool {
        let loses = &self.takes.loses;
        match &self.called {
            Called::Project { .. } => loses.asks() || !loses.copies.is_empty(),
            // (It begins anew from its own words anyway.)
            Called::Chat { .. } => {
                loses.working + loses.background + loses.files > 0 || loses.has_more_files
            }
            _ => loses.asks(),
        }
    }

    #[cfg(test)]
    pub(crate) fn of(what: Doomed, called: Called, takes: Takes) -> Self {
        Self {
            what,
            chat: None,
            called,
            takes,
        }
    }
}

/// Whether the person will be asked before `thread` is deleted, as far as that can be said without looking into its folder.
pub fn asks_before(thread: &Thread) -> bool {
    let is_at_work = matches!(
        thread.status,
        ThreadStatus::Running | ThreadStatus::WaitingApproval
    );
    let is_fork = (thread.parent.as_ref()).is_some_and(|parent| parent.source.is_some());
    let has_none =
        thread.native_session_id.is_none() && thread.harness_sessions.is_empty() && !is_fork;
    is_at_work || thread.is_waiting() || thread.role.is_some() && thread.is_started() && has_none
}

/// What this window deleted and can still bring back.
#[derive(Debug, Clone)]
pub struct Gone {
    id: DeletionId,
    /// Those that aren't gone for good yet.
    what: Vec<(DeletionId, Goes)>,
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
        &self.id
    }

    fn has(&self, thread: &Thread) -> bool {
        self.what.iter().any(|(_, goes)| match goes {
            Goes::Chat(id) => id == &thread.id,
            Goes::Project(id) => id == &thread.project_id,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Goes {
    Chat(ThreadId),
    Project(ProjectId),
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
    /// What was shown before each that comes back, until all of that is there.
    returns: Vec<(DeletionId, Shown)>,
    /// New coordinator chats that went because the ones before come back: what was typed in them goes there too.
    left_typed: Vec<(ProjectId, ThreadId)>,
    /// What waits for the first list of chats.
    waits: Vec<Then>,
}

type Then = Box<dyn FnOnce(&mut AppStore, &mut Context<AppStore>)>;

type Answer = Result<Response, ErrorBody>;

impl AppStore {
    /// What can still be brought back here, the last one at the end.
    pub fn gone(&self) -> &[Gone] {
        &self.deleting.gone
    }

    /// Deletes at once. The person is asked first (`StoreEvent::AskDelete`) where Undo wouldn't bring everything back.
    pub fn delete(&mut self, what: Vec<Doomed>, cx: &mut Context<Self>) {
        self.once_listed(cx, |store, cx| store.delete_listed(what, cx));
    }

    /// In a window that has just come nothing is known yet.
    pub(crate) fn once_listed(
        &mut self,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
    ) {
        // (There is always one: that of the chats outside projects.)
        if self.workspace.projects.is_empty() {
            self.deleting.waits.push(Box::new(then));
        } else {
            then(self, cx);
        }
    }

    /// The list of chats is there, for the first time or after a while without it.
    pub(super) fn is_listed(&mut self, cx: &mut Context<Self>) {
        for then in std::mem::take(&mut self.deleting.waits) {
            then(self, cx);
        }
    }

    fn delete_listed(&mut self, what: Vec<Doomed>, cx: &mut Context<Self>) {
        let going: Vec<_> = (what.into_iter())
            .filter_map(|what| {
                let called = self.called(&what)?;
                let takes = Takes::default();
                Some(Going {
                    chat: self.chat_of(&what),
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
    pub fn delete_told(
        &mut self,
        mut going: Vec<Going>,
        keep_copies: bool,
        cx: &mut Context<Self>,
    ) {
        if going.is_empty() {
            return;
        }
        for one in &mut going {
            one.chat = self.chat_of(&one.what);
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
        // (One line for all of them: only what is true of each.)
        let mut deleters = Vec::new();
        if gone
            .iter()
            .all(|(_, deletion)| !deletion.deleters.is_empty())
        {
            let all = gone.iter().flat_map(|(_, deletion)| &deletion.deleters);
            deleters.extend(all.cloned());
        }
        let copies_kept = gone.iter().map(|(_, deletion)| deletion.copies_kept).sum();
        let called: Vec<_> = gone.iter().map(|(one, _)| one.called.clone()).collect();
        let all = gone.iter().map(|(one, _)| &one.takes.loses);
        let copies = all.clone().flat_map(|loses| &loses.copies);
        let copies = copies.filter(is_kept).map(|copy| copy.path.clone().into());
        let goes = |(one, deletion): &(Going, Deletion)| {
            let goes = match (&one.what, &one.chat) {
                (Doomed::Project { project_id }, _) => Goes::Project(project_id.clone()),
                (_, Some(id)) => Goes::Chat(id.clone()),
                (_, None) => return None,
            };
            Some((deletion.id.clone(), goes))
        };
        let what: Vec<_> = gone.iter().filter_map(goes).collect();
        let Some((id, _)) = what.first() else {
            return;
        };
        let entry = Gone {
            id: id.clone(),
            line: words::line(
                &called,
                words::files_of(all),
                copies_kept,
                &keepers,
                &deleters,
            ),
            until: cx.background_executor().now() + Duration::from_millis(undo_ms),
            copies: copies.collect(),
            was,
            what,
        };
        let deleting = &mut self.deleting;
        (deleting.known).extend(entry.what.iter().map(|(id, _)| id.clone()));
        let over = deleting.known.len().saturating_sub(KNOWN);
        deleting.known.drain(..over);
        // The new chat is what was asked for.
        if let [(one, _)] = &gone[..]
            && let Doomed::Coordinator { project_id } = &one.what
        {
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
        let was = gone.was.map(|was| (gone.id.clone(), was));
        self.deleting.returns.extend(was);
        let undo = (gone.what.into_iter()).map(|(id, _)| Request::UndoDelete { id });
        self.ask_all(undo.collect(), cx, move |store, answers, cx| {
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
                store.deleting.returns.retain(|(id, _)| *id != gone.id);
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

    fn chat_of(&self, what: &Doomed) -> Option<ThreadId> {
        match what {
            Doomed::Thread { thread_id } => Some(thread_id.clone()),
            Doomed::Coordinator { project_id } => Some(self.coordinator(project_id)?.id.clone()),
            Doomed::Project { .. } => None,
        }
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
                    .filter(|t| t.is_coordinator())
                    .map(|t| t.project_id.clone());
                if is_final && let Some(project_id) = page.clone() {
                    let left = &mut self.deleting.left_typed;
                    left.retain(|(project, _)| *project != project_id);
                    left.push((project_id, thread_id.clone()));
                }
                let page = page.filter(|_| self.pane_at(thread_id).is_some());
                // A project's page stays: another chat is on it.
                if let Some(project_id) = page {
                    self.open_new_coordinator(project_id, Some((thread_id.clone(), is_final)), cx);
                } else if is_final {
                    // What comes in its place is known only as long as it is there.
                    let next = self.after(thread_id);
                    self.forget_thread(thread_id, next, cx);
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
                self.deleting.left_typed.retain(|(p, _)| p != project_id);
                // (Of those the engine tells it says nothing more.)
                crate::attention::withdraw_all_of(project_id, cx);
                for thread in &threads {
                    crate::attention::withdraw(thread.as_str(), cx);
                    if is_final {
                        self.forget_thread(thread, None, cx);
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
            // Gone for good already: somebody wrote in the new chat, say.
            Event::ThreadDeleted { thread_id } => {
                self.is_past_undo(&Goes::Chat(thread_id.clone()), cx);
            }
            Event::ProjectRemoved { project_id } => {
                self.is_past_undo(&Goes::Project(project_id.clone()), cx);
            }
            Event::ThreadBack { thread } => {
                let left = &mut self.deleting.left_typed;
                let at = (left.iter()).position(|(project, _)| *project == thread.project_id);
                if let Some((_, from)) = at
                    .filter(|_| thread.is_coordinator())
                    .map(|at| left.remove(at))
                {
                    let to = thread.id.clone();
                    self.ensure_thread(&to, cx);
                    // At once, not only when the engine has said which chat the page has now: who types goes on typing.
                    if let Some((column, row)) = self.pane_at(&from)
                        && self.pane_at(&to).is_none()
                    {
                        self.layout[column][row] = to.clone();
                        if self.selected.as_ref() == Some(&from) {
                            self.select_thread(to.clone(), cx);
                        }
                    }
                    cx.emit(StoreEvent::TypedMeanwhile { from, to });
                }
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
                    // Whoever deleted it is gone: one window says it.
                    None => crate::windows::speaks(cx.entity_id(), self.remote(), cx),
                };
                if is_ours {
                    cx.emit(StoreEvent::Notify {
                        message: words_on_a_line(text, SAID),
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
        let returns = std::mem::take(&mut self.deleting.returns);
        let (here, wait): (Vec<_>, _) =
            (returns.into_iter()).partition(|(_, was)| was.going.iter().all(is_there));
        self.deleting.returns = wait;
        for (_, was) in here {
            self.show_again(was, cx);
        }
    }

    fn is_past_undo(&mut self, goes: &Goes, cx: &mut Context<Self>) {
        let mut is_changed = false;
        self.deleting.gone.retain_mut(|gone| {
            let before = gone.what.len();
            gone.what.retain(|(_, one)| one != goes);
            is_changed |= gone.what.len() != before;
            !gone.what.is_empty()
        });
        if is_changed {
            cx.notify();
        }
    }

    fn show_again(&mut self, was: Shown, cx: &mut Context<Self>) {
        // (First: another machine's page puts back what was here before it, as it was then.)
        self.leave_place(cx);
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

    /// None of these are shown any more: what is left stays, or a new chat comes.
    fn leave(&mut self, threads: &[ThreadId], cx: &mut Context<Self>) {
        let had = self
            .selected
            .as_ref()
            .is_some_and(|id| threads.contains(id));
        for id in threads {
            self.take_pane(id);
        }
        if had {
            self.selected = self.panes().first().cloned();
            if self.selected.is_none() {
                self.new_chat(None, cx);
            }
        }
        cx.notify();
    }

    /// The project's page, with the coordinator chat it has now. With `instead` it takes the place of that one, wherever this window shows it
    /// (`true`: that one is gone for good).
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
                            store.select_thread(new, cx);
                        }
                    }
                    None => store.leave(std::slice::from_ref(&old), cx),
                }
            }
            if is_final && !is_back {
                store.forget_thread(&old, None, cx);
            }
            cx.notify();
        });
    }
}
