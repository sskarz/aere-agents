// Changed for Aere Agents: new here.
//! ⌘W, and the way back. The innermost thing closes first: what stands over the window, an artifact or a page in the side panel, a project's
//! thread (its project's page comes), then the chat or the project itself.

use super::*;

/// Two presses closer together than this are a key that is held.
const HELD: std::time::Duration = std::time::Duration::from_millis(120);

/// What ⌘W closes.
#[derive(Debug, PartialEq)]
pub(super) enum Innermost {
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
    pub(super) fn innermost(&self, cx: &App) -> Innermost {
        let store = self.store.read(cx);
        if store.has_page() {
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
        // Held down, it is one press.
        let now = cx.background_executor().now();
        let last = self.closed_at.replace(now);
        if last.is_some_and(|last| now.duration_since(last) < HELD) {
            return;
        }
        if self.dock_open && self.panel.read(cx).docked_focused(window, cx) {
            return self.hide_dock(window, cx);
        }
        if self.closes_terminal_there(window, cx) {
            return;
        }
        let innermost = self.innermost(cx);
        if innermost != Innermost::Page && self.store.read(cx).place_shown().is_some() {
            return self.close_place(cx);
        }
        let shown = self.store.read(cx).selected.clone();
        match innermost {
            Innermost::Nothing => {}
            Innermost::Page if self.library_steps_back(cx) => {}
            Innermost::Page => self.store.update(cx, |s, cx| {
                s.leave_page();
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
            Innermost::Chat | Innermost::Pane => {
                let Some(shown) = shown else { return };
                self.store.update(cx, |s, cx| match innermost {
                    Innermost::Pane => s.close_pane(&shown, cx),
                    _ => s.close_chat(shown, false, cx),
                });
            }
        }
    }

    /// The project whose page shows, or one of whose threads does, makes room for a new chat.
    pub(super) fn leave_project(&mut self, cx: &mut Context<Self>) {
        self.store.update(cx, |s, cx| {
            if s.panes().len() > 1
                && let Some(shown) = s.selected.clone()
            {
                s.close_pane(&shown, cx);
                return;
            }
            s.new_chat(None, cx);
        });
    }

    /// Esc: an artifact closes first, then it goes back.
    pub(super) fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.innermost(cx) == Innermost::Artifact {
            let chat = self.store.read(cx).selected.clone();
            let shown = chat.and_then(|chat| self.panel.read(cx).artifact_shown(&chat).cloned());
            if shown.is_some_and(|shown| shown.update(cx, |shown, cx| shown.stops_playing(cx))) {
                return true;
            }
            return self.panel.update(cx, |panel, cx| panel.close_shown(cx));
        }
        self.go_back(window, cx)
    }

    /// ⌘[ in a project's thread: its project's page, or there its list. Whether there was anywhere to go back to.
    pub(super) fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.innermost(cx) == Innermost::Beside {
            self.leave_beside(window, cx);
            return true;
        }
        if self.library_steps_back(cx) {
            return true;
        }
        let store = self.store.read(cx);
        let shown = store.selected.as_ref();
        let thread = shown.and_then(|id| store.workspace.thread(id));
        let is_covered = store.has_page();
        if !is_covered && store.place_shown().is_some() {
            return self.back_in_place(cx);
        }
        let Some(project) = thread
            .filter(|t| !is_covered && !t.is_coordinator())
            .map(|t| t.project_id.clone())
            .filter(|project| !store.chats_projects().contains(project))
        else {
            return false;
        };
        self.store.update(cx, |s, cx| s.open_project(project, cx));
        true
    }

    /// ⌥⌘P. It means something only on a project's page.
    pub(super) fn toggle_project_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.store.read(cx).project_shown().is_none() {
            return cx.propagate();
        }
        self.toggle_panel(window, cx);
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
