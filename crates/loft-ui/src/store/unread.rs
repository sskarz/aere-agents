// Changed for Aere Agents: new here.
//! What the person hasn't seen yet. The engine keeps it, so it outlives a restart and is the same in every window; here is what of it isn't on
//! this window's screen, and what is there is said to be seen.

use super::AppStore;
use gpui_kit::Context;
use loft_protocol::{Request, Thread, ThreadId};

impl AppStore {
    /// How `thread` stands now.
    pub(super) fn note_unread(&mut self, thread: &Thread, cx: &mut Context<Self>) {
        if !thread.is_unread {
            self.unread.remove(&thread.id);
        } else if (self.pane_at(&thread.id).is_some() && !self.is_covered(&thread.id))
            || self.is_seen(&thread.id)
        {
            self.see(vec![thread.id.clone()], cx);
        } else {
            self.unread.insert(thread.id.clone());
        }
    }

    /// The whole list is new.
    pub(super) fn note_all_unread(&mut self, cx: &mut Context<Self>) {
        let unread = self.workspace.threads.iter().filter(|t| t.is_unread);
        self.unread = unread.map(|t| t.id.clone()).collect();
        self.see_shown(cx);
    }

    /// What is on the screen is seen.
    pub(crate) fn see_shown(&mut self, cx: &mut Context<Self>) {
        let beside = self.thread_beside().filter(|id| self.is_seen(id));
        let shown = self.layout.iter().flatten().chain(beside);
        let shown: Vec<_> = shown
            .filter(|id| self.unread.contains(id) && !self.is_covered(id))
            .cloned()
            .collect();
        self.see(shown, cx);
    }

    pub(crate) fn see(&mut self, threads: Vec<ThreadId>, cx: &mut Context<Self>) {
        for id in &threads {
            self.unread.remove(id);
        }
        // (Those it has already as seen need no word.)
        let threads: Vec<_> = (threads.into_iter())
            .filter(|id| self.workspace.thread(id).is_some_and(|t| t.is_unread))
            .collect();
        if !threads.is_empty() {
            // Not heard, it says so again with the next news of them.
            self.request_result(
                Request::MarkSeen {
                    thread_ids: threads,
                },
                cx,
                |_, _, _| {},
            );
        }
    }
}
