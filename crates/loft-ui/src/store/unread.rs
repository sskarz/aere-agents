// Changed for Aere Agents: new here.
//! What the person hasn't seen yet. The engine keeps it, so it outlives a restart and is the same in every window; here is what of it isn't on
//! this window's screen, and what is there is said to be seen.

use super::AppStore;
use gpui_kit::Context;
use loft_protocol::{Request, Thread, ThreadId};

/// So many in one request. (The engine takes no more than 1,000.)
const AT_ONCE: usize = 500;

impl AppStore {
    /// Whether a page like the inbox stands in a chat's place.
    pub(crate) fn has_page(&self) -> bool {
        self.automations_open || self.inbox_open || self.board_open || self.artifacts_open
    }

    pub(crate) fn leave_page(&mut self) {
        self.automations_open = false;
        self.inbox_open = false;
        self.board_open = false;
        self.artifacts_open = false;
    }

    /// Whether the person has this chat before them: it has a pane or stands beside its project's chat, and no page like the inbox stands in its place.
    fn is_in_sight(&self, id: &ThreadId) -> bool {
        let has_page = self.has_page();
        let has_pane = self.pane_at(id).is_some() && !self.is_covered(id);
        !has_page && (has_pane || self.is_seen(id))
    }

    /// How `thread` stands now.
    pub(super) fn note_unread(&mut self, thread: &Thread, cx: &mut Context<Self>) {
        if !thread.is_unread {
            self.unread.remove(&thread.id);
        } else if self.is_in_sight(&thread.id) {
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

    /// What is on the screen, and still counts as unread.
    pub(crate) fn unread_in_sight(&self) -> Vec<ThreadId> {
        let shown = self.unread.iter().filter(|id| self.is_in_sight(id));
        shown.cloned().collect()
    }

    /// What is on the screen is seen.
    pub(crate) fn see_shown(&mut self, cx: &mut Context<Self>) {
        let shown = self.unread_in_sight();
        if !shown.is_empty() {
            self.see(shown, cx);
            cx.notify();
        }
    }

    pub(crate) fn see(&mut self, threads: Vec<ThreadId>, cx: &mut Context<Self>) {
        for id in &threads {
            self.unread.remove(id);
        }
        // (Those it has already as seen need no word.)
        let threads: Vec<_> = (threads.into_iter())
            .filter(|id| self.workspace.thread(id).is_some_and(|t| t.is_unread))
            .collect();
        for some in threads.chunks(AT_ONCE) {
            let thread_ids = some.to_vec();
            // Not heard, it says so again with the next news of them.
            self.request_result(Request::MarkSeen { thread_ids }, cx, |_, _, _| {});
        }
    }
}
