// Added for Aere Agents.
//! What stands unsent in a chat's message box is kept by the engine, once per chat, and every window hears of it: what
//! another window (or a phone) made of it isn't mistaken for what this one had kept a moment ago.

use super::{AppStore, StoreEvent};
use gpui_kit::Context;
use loft_protocol::{Request, ThreadId};
use std::collections::HashMap;
use std::time::Duration;

/// So long the engine may take to say back what it was given to keep. After
/// that it never will (it said nothing: it had just that already).
const SAID_BACK: Duration = Duration::from_secs(10);

/// What this window gave the engine to keep and hasn't heard back of, the
/// oldest first.
#[derive(Default)]
pub(crate) struct UnderWay {
    of: HashMap<ThreadId, Vec<(u64, String)>>,
    count: u64,
}

impl UnderWay {
    fn add(&mut self, thread: &ThreadId, text: String) -> u64 {
        self.count += 1;
        let all = self.of.entry(thread.clone()).or_default();
        all.push((self.count, text));
        self.count
    }

    fn forget(&mut self, thread: &ThreadId, one: u64) {
        if let Some(all) = self.of.get_mut(thread) {
            all.retain(|(id, _)| *id != one);
            if all.is_empty() {
                self.of.remove(thread);
            }
        }
    }

    /// The engine keeps `now`. Whether that is news here: not if it came from
    /// here, nor while something newer of ours is on its way.
    fn is_news(&mut self, thread: &ThreadId, now: &str) -> bool {
        let Some(all) = self.of.get_mut(thread) else {
            return true;
        };
        if let Some(at) = all.iter().position(|(_, text)| text.trim() == now.trim()) {
            all.drain(..=at);
            if all.is_empty() {
                self.of.remove(thread);
            }
        }
        false
    }
}

impl AppStore {
    /// Save a thread's unsent composer text (empty clears it).
    pub fn set_draft(&mut self, thread_id: ThreadId, text: String, cx: &mut Context<Self>) {
        let text = self.draft_of(&thread_id, text);
        if text.trim() == self.draft_kept(&thread_id).trim() {
            return;
        }
        let one = self.drafts_under_way.add(&thread_id, text.clone());
        let of = thread_id.clone();
        self.request(Request::SetDraft { thread_id, text }, cx, |_, _, _| {});
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAID_BACK).await;
            let _ = this.update(cx, |store, _| store.drafts_under_way.forget(&of, one));
        })
        .detach();
    }

    /// The draft that is kept of a chat, or is about to be.
    pub(crate) fn draft_kept(&self, thread_id: &ThreadId) -> &str {
        let under_way = self.drafts_under_way.of.get(thread_id);
        if let Some((_, text)) = under_way.and_then(|all| all.last()) {
            return text;
        }
        let thread = self.workspace.thread(thread_id);
        thread.and_then(|t| t.draft_text()).unwrap_or_default()
    }

    /// The drafts that the engine keeps: of `only` this chat, or of all.
    pub(super) fn drafts_there(&self, only: Option<&ThreadId>) -> Vec<(ThreadId, String)> {
        let threads = self.workspace.threads.iter();
        let threads = threads.filter(|t| only.is_none_or(|only| t.id == *only));
        let draft = |t: &loft_protocol::Thread| t.draft_text().unwrap_or_default().to_owned();
        threads.map(|t| (t.id.clone(), draft(t))).collect()
    }

    /// Says which of the drafts are others now than `before`.
    pub(super) fn hear_of_drafts(
        &mut self,
        before: Vec<(ThreadId, String)>,
        cx: &mut Context<Self>,
    ) {
        for (thread_id, was) in before {
            let Some(thread) = self.workspace.thread(&thread_id) else {
                continue;
            };
            let now = thread.draft_text().unwrap_or_default();
            if now != was && self.drafts_under_way.is_news(&thread_id, now) {
                cx.emit(StoreEvent::DraftChanged { thread_id, was });
            }
        }
    }

    /// The line to the engine is a new one: nothing is said back any more.
    pub(super) fn forgets_drafts_under_way(&mut self) {
        self.drafts_under_way.of.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_kept_from_here_is_no_news() {
        let (mut ours, chat) = (UnderWay::default(), ThreadId("a".into()));
        assert!(ours.is_news(&chat, "from elsewhere"));
        ours.add(&chat, "x".into());
        ours.add(&chat, "xy".into());
        let last = ours.add(&chat, "xyz".into());
        assert!(
            !ours.is_news(&chat, "from elsewhere"),
            "ours comes after it"
        );
        // (The first was never said back.)
        assert!(!ours.is_news(&chat, "xy"));
        assert!(
            !ours.is_news(&chat, "x"),
            "that is somebody's, but ours comes after it"
        );
        ours.forget(&chat, last);
        assert!(ours.is_news(&chat, "xy"));
        assert!(ours.of.is_empty());
    }
}
