// Changed for Aere Agents: new here.
//! Closing a chat and opening it again. A closed chat ends and leaves the list; nothing of it is deleted.

use super::{AppStore, StoreEvent, is_blank};
use gpui_kit::Context;
use loft_protocol::{ErrorCode, ProjectId, Request, Response, Thread, ThreadId, ThreadStatus};
use std::path::Path;

/// So many closed chats a window can open again, the last one first.
const KEPT: usize = 20;

/// The chats this window closed, the last one at the end.
#[derive(Default)]
pub(super) struct Closed(Vec<ThreadId>);

impl Closed {
    fn note(&mut self, id: &ThreadId) {
        self.0.retain(|it| it != id);
        self.0.push(id.clone());
        let over = self.0.len().saturating_sub(KEPT);
        self.0.drain(..over);
    }

    /// The last one that still is closed. Those after it are opened again already, or deleted.
    fn take(&mut self, is_closed: impl Fn(&ThreadId) -> bool) -> Option<ThreadId> {
        while let Some(id) = self.0.pop() {
            if is_closed(&id) {
                return Some(id);
            }
        }
        None
    }
}

impl AppStore {
    /// The chat ends and leaves the list. The person is asked first if that throws something away; with `force` they said yes.
    pub fn close_chat(&mut self, thread_id: ThreadId, force: bool, cx: &mut Context<Self>) {
        let body = Request::ArchiveThread {
            thread_id: thread_id.clone(),
            force,
        };
        self.request_result(body, cx, move |store, result, cx| match result {
            Ok(_) => {
                let is_blank = (store.workspace.thread(&thread_id))
                    .is_some_and(|t| !t.is_started() && t.draft_text().is_none());
                if !is_blank {
                    store.closed.note(&thread_id);
                }
                store.show_another(&thread_id, cx);
            }
            Err(err) if err.code == ErrorCode::Conflict && !force => {
                cx.emit(StoreEvent::ConfirmArchive {
                    thread_id,
                    reason: err.message,
                });
            }
            Err(err) => store.notify_result(Err(err), cx),
        });
    }

    /// The chat this window closed last goes on where it was. Without one nothing happens.
    pub fn reopen_chat(&mut self, cx: &mut Context<Self>) {
        let workspace = &self.workspace;
        let is_closed = |id: &ThreadId| {
            (workspace.thread(id)).is_some_and(|t| t.status == ThreadStatus::Archived)
        };
        if let Some(id) = self.closed.take(is_closed) {
            self.unarchive_thread(id, cx);
        }
    }

    pub fn unarchive_thread(&mut self, thread_id: ThreadId, cx: &mut Context<Self>) {
        let body = Request::UnarchiveThread {
            thread_id: thread_id.clone(),
        };
        self.request_result(body, cx, move |store, result, cx| match result {
            Ok(Response::Thread { .. } | Response::Ok) => store.select_thread(thread_id, cx),
            Ok(_) => {}
            Err(err) => store.notify_result(Err(err), cx),
        });
    }

    /// `thread` is closed or gone: where it was, another one is.
    pub(super) fn show_another(&mut self, thread_id: &ThreadId, cx: &mut Context<Self>) {
        if self.selected.as_ref() != Some(thread_id) {
            // Shown beside the one with the focus: just that pane goes.
            if self.take_pane(thread_id).is_some() {
                cx.notify();
            }
            return;
        }
        let next = self.after(thread_id);
        self.take_pane(thread_id);
        // (The panes that are left stay, one of them with the focus.)
        self.selected = self.panes().first().cloned();
        if self.selected.is_none() {
            match next {
                Some(id) => self.select_thread(id, cx),
                None => self.new_chat(None, cx),
            }
        }
        cx.notify();
    }

    /// After a chat comes the one used last, after a project's thread the project's page: never one for the other.
    fn after(&self, thread_id: &ThreadId) -> Option<ThreadId> {
        let project = &self.workspace.thread(thread_id)?.project_id;
        if let Some(coordinator) = self.coordinator(project)
            && &coordinator.id != thread_id
        {
            return Some(coordinator.id.clone());
        }
        self.last_chat(Some(thread_id))
    }

    /// The chat outside projects that was used last.
    pub fn last_chat(&self, but: Option<&ThreadId>) -> Option<ThreadId> {
        let plain = self.chats_projects();
        let is_one = |t: &&Thread| {
            Some(&t.id) != but
                && t.status != ThreadStatus::Archived
                && !is_blank(t, &self.set_aside)
                && plain.contains(&t.project_id)
        };
        let chats = self.workspace.threads.iter().filter(is_one);
        chats.max_by_key(|t| t.last_used_ms()).map(|t| t.id.clone())
    }

    /// What the chats outside projects are filed under. (It looks at the disk once, for however many projects.)
    pub fn chats_projects(&self) -> Vec<ProjectId> {
        let dirs = self.chats_dirs();
        let projects = self.workspace.projects.iter();
        let chats = projects.filter(|p| dirs.iter().any(|dir| Path::new(&p.root_path) == dir));
        chats.map(|p| p.id.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(at: usize) -> ThreadId {
        ThreadId::from(format!("chat {at}"))
    }

    #[test]
    fn the_last_closed_comes_back_first() {
        let mut closed = Closed::default();
        for at in 0..KEPT + 5 {
            closed.note(&id(at));
        }
        // Closed twice, it is there once.
        closed.note(&id(10));
        assert_eq!(closed.0.len(), KEPT);
        assert_eq!(closed.take(|_| true), Some(id(10)));
        // One that is open again, or gone, is passed over for good.
        assert_eq!(closed.take(|it| it != &id(KEPT + 4)), Some(id(KEPT + 3)));
        let mut left = 0;
        while closed.take(|_| true).is_some() {
            left += 1;
        }
        assert_eq!(left, KEPT - 3);
    }
}
