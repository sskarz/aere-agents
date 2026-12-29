// Changed for Aere Agents: new here.
//! What the person is told of while they work elsewhere. The engine sees to a project's threads (`Event::NoticeShown`); the chats of which the
//! person hears directly, those outside projects and the coordinators', are seen to here.

use super::{AppStore, has_finished};
use crate::attention::{self, Notice, Opens};
use gpui_kit::{Context, Subscription};
use loft_protocol::{Event, RequestKind, RuntimeRequest, Thread, ThreadId, ThreadStatus};
use std::collections::HashMap;

/// Chats that ask something this window hasn't heard yet.
pub(super) type Unheard = HashMap<ThreadId, Subscription>;

/// How a thread stood: its status, whether it was put away, and whether it needed the person.
pub(super) type Before = Option<(ThreadStatus, bool, bool)>;

impl AppStore {
    pub(super) fn stood(&self, id: &ThreadId) -> Before {
        let thread = self.workspace.thread(id)?;
        Some((thread.status, thread.is_resolved(), thread.needs_person()))
    }

    /// How a chat stands changed.
    pub(super) fn on_status_change(
        &mut self,
        id: &ThreadId,
        before: Before,
        cx: &mut Context<Self>,
    ) {
        self.refresh_badge();
        let Some(thread) = self.workspace.thread(id) else {
            return;
        };
        if thread.number().is_some() {
            return;
        }
        let has_ended = has_finished(
            before.map(|(status, is_resolved, _)| (status, is_resolved)),
            (thread.status, thread.limit.is_some()),
        );
        let needs = thread.needs_person();
        let needed = before.is_some_and(|(.., needed)| needed);
        if has_ended && !thread.is_coordinator() {
            self.unheard.remove(id);
            let how = match thread.status {
                ThreadStatus::Error => "stopped with an error",
                _ => "is done",
            };
            self.tell_of(id, how, String::new(), cx);
        } else if needs && !needed {
            self.tell_what_it_asks(id, cx);
        } else if !needs && (needed || !thread.is_unread && crate::windows::is_in_front(cx)) {
            // Answered, or seen. (What is on the screen counts as seen though nobody looks: it isn't taken back for that.)
            self.unheard.remove(id);
            attention::withdraw(id.as_str(), cx);
        }
    }

    /// The list of chats is there again: what happened meanwhile was said to nobody. `before`: how they stood.
    pub(super) fn catch_up(&mut self, before: HashMap<ThreadId, Before>, cx: &mut Context<Self>) {
        for (key, id) in attention::chats_told_by(cx.entity_id(), cx) {
            let needed = matches!(before.get(&id), Some(Some((.., true))));
            let still = self.workspace.thread(&id);
            // (One that is done was perhaps never looked at, though it was on the screen.)
            if still.is_none_or(|thread| needed && !thread.needs_person()) {
                attention::withdraw(&key, cx);
            }
        }
        // (At the first look at an engine nothing is new.)
        if before.is_empty() {
            return;
        }
        let threads = self.workspace.threads.iter();
        let stood = threads.map(|t| (t.id.clone(), before.get(&t.id).copied().flatten()));
        let changed = stood.filter(|(id, before)| self.stood(id) != *before);
        for (id, before) in changed.collect::<Vec<_>>() {
            self.on_status_change(&id, before, cx);
        }
    }

    pub(super) fn all_stood(&self) -> HashMap<ThreadId, Before> {
        let threads = self.workspace.threads.iter();
        threads
            .map(|thread| (thread.id.clone(), self.stood(&thread.id)))
            .collect()
    }

    /// The person pressed a notification of this.
    pub(crate) fn opens(&mut self, opens: Opens, cx: &mut Context<Self>) {
        self.once_listed(cx, |store, cx| match opens {
            // (It may be gone by now.)
            Opens::Thread(id) if store.workspace.thread(&id).is_none() => {}
            Opens::Thread(id) => store.select_thread(id, cx),
            Opens::Project(id) => store.open_project(id, cx),
        });
    }

    /// Told at once if it is known here what it asks, else as soon as it is.
    fn tell_what_it_asks(&mut self, id: &ThreadId, cx: &mut Context<Self>) {
        if !crate::windows::speaks(cx.entity_id(), self.remote(), cx)
            || crate::windows::is_in_front(cx)
        {
            return;
        }
        if let Some(asked) = self.what_it_asks(id, cx) {
            self.unheard.remove(id);
            self.tell_of(id, "needs you", asked, cx);
            return;
        }
        if self.unheard.contains_key(id) {
            return;
        }
        let (state, waits) = (self.ensure_thread(id, cx), id.clone());
        let hears = cx.observe(&state, move |store, _, cx| {
            let still = store.workspace.thread(&waits);
            if still.is_some_and(Thread::needs_person) {
                store.tell_what_it_asks(&waits, cx);
            } else {
                store.unheard.remove(&waits);
            }
        });
        self.unheard.insert(id.clone(), hears);
    }

    fn what_it_asks(&self, id: &ThreadId, cx: &Context<Self>) -> Option<String> {
        let thread = self.workspace.thread(id)?;
        if let Some(reason) = &thread.handover {
            return Some(reason.clone());
        }
        let state = self.threads.get(id)?.read(cx);
        let model = state.model.as_ref()?;
        let request = model.open_requests().next();
        // (It waits for something else than an answer.)
        let has_none = thread.status != ThreadStatus::WaitingApproval;
        request.map(asked).or(has_none.then(String::new))
    }

    fn tell_of(&self, id: &ThreadId, how: &str, body: String, cx: &mut Context<Self>) {
        let Some(thread) = self.workspace.thread(id) else {
            return;
        };
        let is_muted = self.is_muted(&thread.project_id);
        if is_muted || !crate::windows::speaks(cx.entity_id(), self.remote(), cx) {
            return;
        }
        let name = match self.title_of(thread) {
            title if title.is_empty() => crate::workspace::harness_name(&thread.harness).into(),
            // The end of the line says what it is about: the title makes room for it.
            title => format!("“{}”", crate::command_text::words_on_a_line(&title, 40)),
        };
        let notice = Notice {
            key: id.as_str().to_owned(),
            title: format!("{name} {how}"),
            body,
            opens: Opens::Thread(id.clone()),
        };
        self.post(notice, cx);
    }

    fn post(&self, notice: Notice, cx: &mut Context<Self>) {
        let remote = self.remote().map(str::to_owned);
        attention::tell(notice, cx.weak_entity(), remote, cx);
    }

    /// The engine has something to say of a project, or has no more.
    pub(super) fn hear_of_notices(&mut self, event: &Event, cx: &mut Context<Self>) {
        match event {
            Event::NoticeShown {
                project_id,
                thread_id,
                key,
                title,
                body,
            } if crate::windows::speaks(cx.entity_id(), self.remote(), cx) => {
                let opens = match thread_id {
                    Some(id) => Opens::Thread(id.clone()),
                    None => Opens::Project(project_id.clone()),
                };
                let notice = Notice {
                    key: attention::key_in(project_id, key),
                    title: title.clone(),
                    body: body.clone(),
                    opens,
                };
                self.post(notice, cx);
            }
            Event::NoticeGone { project_id, key } => {
                attention::withdraw(&attention::key_in(project_id, key), cx);
            }
            _ => {}
        }
    }

    /// The person is back, or gone: what the engine tells them goes by it. What is on the screen is seen then.
    pub(crate) fn note_front(&self, is: bool, cx: &mut gpui_kit::App) {
        self.tell_in_front(is);
        if is {
            for id in self.panes() {
                let needs = self.workspace.thread(&id).is_some_and(Thread::needs_person);
                if !needs {
                    attention::withdraw(id.as_str(), cx);
                }
            }
        }
    }

    pub(super) fn tell_in_front(&self, is: bool) {
        if let Some(client) = &self.client {
            client.in_front(is);
        }
    }
}

/// What a request asks, in a few words.
fn asked(request: &RuntimeRequest) -> String {
    let question = &request.detail["questions"][0]["question"];
    match (request.kind, question.as_str()) {
        (RequestKind::Question, Some(question)) => question.to_owned(),
        _ => request.title.clone(),
    }
}
