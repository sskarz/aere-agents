// Changed for Aere Agents: new here.
//! ⌘W, and the way back. The innermost thing closes first: what stands over the window, an artifact or a page in the side panel, a project's
//! thread (its project's page comes), then the chat or the project itself.

use super::*;

/// What ⌘W closes.
#[derive(Debug, PartialEq)]
enum Innermost {
    /// Settings-like pages in the conversation's place.
    Page,
    Artifact,
    /// A thread beside its project's chat: the list comes back.
    Beside,
    /// Back to the page of its project.
    Thread(ProjectId),
    /// The project's page: a chat comes.
    Project,
    Chat,
    /// A chat that hasn't begun: only its pane, and only beside another.
    Pane,
    Nothing,
}

impl WorkspaceView {
    fn innermost(&self, cx: &App) -> Innermost {
        let store = self.store.read(cx);
        if store.automations_open || store.inbox_open || store.board_open {
            return Innermost::Page;
        }
        let Some(thread) = (store.selected.as_ref()).and_then(|id| store.workspace.thread(id))
        else {
            return Innermost::Nothing;
        };
        if self.sides.is_out()
            && matches!(self.panel.read(cx).active_tab(cx), Some(Tab::Artifact(_)))
        {
            return Innermost::Artifact;
        }
        if self.sides.is_out() && self.beside(cx).is_some() {
            return Innermost::Beside;
        }
        if thread.is_coordinator() {
            return Innermost::Project;
        }
        if !store.chats_projects().contains(&thread.project_id) {
            return Innermost::Thread(thread.project_id.clone());
        }
        match self.lists_thread(thread) {
            true => Innermost::Chat,
            false if store.panes().len() > 1 => Innermost::Pane,
            false => Innermost::Nothing,
        }
    }

    /// ⌘W.
    pub(super) fn close_innermost(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let innermost = self.innermost(cx);
        let Some(shown) = self.store.read(cx).selected.clone() else {
            return;
        };
        match innermost {
            Innermost::Nothing => {}
            Innermost::Page => self.store.update(cx, |s, cx| {
                (s.automations_open, s.inbox_open, s.board_open) = (false, false, false);
                cx.notify();
            }),
            Innermost::Artifact => {
                self.panel.update(cx, |panel, cx| panel.close_shown(cx));
            }
            Innermost::Beside => self.leave_beside(window, cx),
            Innermost::Thread(project) => {
                self.store.update(cx, |s, cx| s.open_project(project, cx));
            }
            Innermost::Project => self.leave_project(cx),
            Innermost::Chat => self
                .store
                .update(cx, |s, cx| s.close_chat(shown, false, cx)),
            Innermost::Pane => self.store.update(cx, |s, cx| s.close_pane(&shown, cx)),
        }
    }

    /// The project whose page shows, or one of whose threads does, makes room for a chat.
    pub(super) fn leave_project(&mut self, cx: &mut Context<Self>) {
        self.store.update(cx, |s, cx| {
            if s.panes().len() > 1
                && let Some(shown) = s.selected.clone()
            {
                s.close_pane(&shown, cx);
                return;
            }
            match s.last_chat(None) {
                Some(chat) => s.select_thread(chat, cx),
                None => s.new_chat(None, cx),
            }
        });
    }

    /// ⌘[ and Esc in a project's thread: its project's page, or there its list. Whether there was anywhere to go back to.
    pub(super) fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match self.innermost(cx) {
            Innermost::Beside => self.leave_beside(window, cx),
            Innermost::Thread(project) => {
                self.store.update(cx, |s, cx| s.open_project(project, cx));
            }
            _ => return false,
        }
        true
    }

    /// ⌥⌘P. It means something only on a project's page.
    pub(super) fn toggle_project_panel(&mut self, cx: &mut Context<Self>) {
        if self.store.read(cx).project_shown().is_none() {
            return cx.propagate();
        }
        self.toggle_panel(cx);
        // The next time it stands beside the chat again.
        if !self.sides.is_out() {
            self.panel
                .update(cx, |panel, cx| panel.set_maximized(false, cx));
        }
        cx.notify();
    }

    /// ⌥⌘F, on a project's page: its threads, to look through.
    pub(super) fn search_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.store.read(cx).project_shown().is_none() {
            return cx.propagate();
        }
        self.search_threads(window, cx);
    }
}
