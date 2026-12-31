// Changed for Aere Agents: new here.
//! The page with all artifacts in the window's main area (`project/library.rs`): what opens it, and the way back.

use super::WorkspaceView;
use crate::project::artifact::ArtifactView;
use crate::project::design::DesignEvent;
use crate::project::library::{Leaves, Library};
use gpui_kit::{AppContext as _, Context, Entity, Window};
use loft_protocol::ArtifactId;

impl WorkspaceView {
    /// The list of them all.
    pub(crate) fn open_artifacts(&mut self, cx: &mut Context<Self>) {
        self.show_artifact_list(cx);
        self.store.update(cx, |s, cx| {
            s.leave_page();
            s.artifacts_open = true;
            cx.notify();
        });
        self.uncover(cx);
        cx.notify();
    }

    /// One of them, with the whole page, or the list.
    pub(super) fn open_artifact_page(
        &mut self,
        id: Option<ArtifactId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = id else {
            return self.open_artifacts(cx);
        };
        let store = self.store.read(cx);
        let is_here = store.artifacts_open;
        let is_from_chat = !is_here && store.selected.is_some() && !store.has_page();
        // (From one that came from a chat, the way back stays.)
        let page = self.library(window, cx);
        let stays = is_here && page.read(cx).comes_from_chat();
        self.show_artifact_list(cx);
        let view = self
            .panel
            .update(cx, |panel, cx| panel.artifact_view(&id, cx));
        let hears = cx.subscribe_in(&view, window, |this, view, event, window, cx| match event {
            DesignEvent::Escaped => {
                this.library_steps_back(cx);
            }
            DesignEvent::Writes => this.writes_about(view.clone(), window, cx),
        });
        page.update(cx, |page, cx| {
            page.open(id, view, (is_from_chat || stays, hears), cx)
        });
        self.store.update(cx, |s, cx| {
            s.leave_page();
            s.artifacts_open = true;
            cx.notify();
        });
        cx.notify();
    }

    pub(super) fn library(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<Library> {
        if let Some(page) = &self.library_page {
            return page.clone();
        }
        let store = self.store.clone();
        let page = cx.new(|cx| Library::new(&store, window, cx));
        cx.subscribe_in(&page, window, |this, _, Leaves, window, cx| {
            this.go_back(window, cx);
        })
        .detach();
        self.library_page = Some(page.clone());
        page
    }

    /// The person has something to say of what they picked there: the design stands beside its chat then.
    fn writes_about(
        &mut self,
        view: Entity<ArtifactView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((chat, id)) = view.read(cx).made_in() else {
            return;
        };
        if self.store.read(cx).workspace.thread(&chat).is_none() {
            return;
        }
        self.store.update(cx, |s, cx| {
            s.select_thread(chat.clone(), cx);
        });
        self.open_panel();
        self.panel.update(cx, |panel, cx| {
            panel.open_artifact(&chat, id, window, cx);
        });
        self.focus_chat(window, cx);
    }

    /// What was begun on the one that had the page isn't lost.
    fn show_artifact_list(&mut self, cx: &mut Context<Self>) {
        let Some(page) = &self.library_page else {
            return;
        };
        if let Some((id, view)) = page.update(cx, |page, cx| page.show_list(cx)) {
            view.update(cx, |view, cx| view.keeps_name(cx));
            self.panel
                .update(cx, |panel, cx| panel.lets_go(&id, &view, cx));
        }
    }

    /// Something else is in the main area again: nothing is kept open behind it.
    pub(super) fn close_left_library(&mut self, cx: &mut Context<Self>) {
        let page = self.library_page.as_ref();
        if page.is_some_and(|page| page.read(cx).shown().is_some()) {
            self.show_artifact_list(cx);
        }
    }

    /// From an artifact to the list, and from there to what was before. Whether that page was there.
    pub(super) fn library_steps_back(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.store.read(cx).artifacts_open {
            return false;
        }
        let page = self.library_page.as_ref();
        let has_list = page.is_some_and(|page| page.read(cx).has_list_behind());
        self.show_artifact_list(cx);
        if !has_list {
            self.store.update(cx, |s, cx| {
                s.leave_page();
                cx.notify();
            });
        }
        cx.notify();
        true
    }
}
