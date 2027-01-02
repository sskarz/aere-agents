// Changed for Aere Agents.
//! The workbench panel beside the conversation, per thread: one strip of
//! tabs of any kind (files, changes, terminals, browser pages, open files,
//! subagents) and a + menu to open more.

pub mod agent;
pub mod changes;
pub mod device;
pub mod device_tabs;
pub mod device_tools;
pub mod device_touch;
pub mod dock;
pub mod docs;
pub mod files;
pub mod page;
pub mod slides;
pub mod terminal;
pub mod viewer;

use crate::its_window::ItsWindow as _;
use crate::press::ClaimsPress as _;
use crate::project::artifact::ArtifactView;
use crate::project::artifacts;
#[cfg(all(test, feature = "test-support"))]
use crate::project::artifacts::ArtifactsView;
use crate::project::context::ContextView;
use crate::project::design::DesignEvent;
use crate::project::new_thread::{CardEvent, NewThreadCard};
use crate::project::threads::{ListEvent, ThreadsView};
use crate::reader::Says as _;
use crate::spinner::Spinner;
use crate::store::{AppStore, ThreadState};
use crate::theme::Palette;
use crate::title_bar::MovesWindow as _;
use agent::AgentView;
use changes::ChangesView;
use files::{FileTree, FileTreeEvent};
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, AppContext as _, Bounds, Context, Entity, FontWeight, InteractiveElement as _,
    IntoElement, ParentElement as _, Pixels, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, WeakEntity, Window, canvas, div, prelude::FluentBuilder as _, px,
};
use loft_protocol::{ArtifactId, FsRoot, ItemId, ProjectId, Request, Response, ThreadId, TurnId};
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use terminal::TerminalPane;
use viewer::FileViewer;

/// A kind of panel tab (title-bar shortcuts, the palette, the + menu).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tab {
    /// A project's threads, beside its coordinator.
    Threads,
    /// What the project's agents made (all of it, in the list's place), and one of those things.
    Artifacts,
    Artifact(ArtifactId),
    /// What the project's agents know.
    Context,
    Files,
    Changes,
    Terminal,
    Browser,
    /// An iOS simulator or Android emulator (ADR-0020).
    Device,
    /// Ephemeral `/btw` side-chat beside the conversation.
    Btw,
    File(String),
    Agent(ItemId),
}

/// An open tab.
enum Open {
    Threads {
        view: Entity<ThreadsView>,
        _sub: Subscription,
    },
    Artifact {
        id: ArtifactId,
        view: Entity<ArtifactView>,
        _subs: [Subscription; 2],
    },
    Context(Entity<ContextView>),
    Files,
    Changes,
    Btw,
    Terminal {
        key: String,
        pane: Entity<TerminalPane>,
    },
    /// The thread's page of the daemon's browser, streamed: the same tab
    /// the web client and the thread's agent see.
    Page {
        view: Entity<page::PageView>,
    },
    /// A simulator or emulator on the daemon's computer, streamed.
    Device {
        view: Entity<device::DeviceView>,
    },
    File {
        path: String,
        viewer: Entity<FileViewer>,
    },
    Agent {
        id: ItemId,
        view: Entity<AgentView>,
    },
}

impl Open {
    fn kind(&self) -> Tab {
        match self {
            Open::Threads { .. } => Tab::Threads,
            Open::Artifact { id, .. } => Tab::Artifact(id.clone()),
            Open::Context(_) => Tab::Context,
            Open::Files => Tab::Files,
            Open::Changes => Tab::Changes,
            Open::Btw => Tab::Btw,
            Open::Terminal { .. } => Tab::Terminal,
            Open::Page { .. } => Tab::Browser,
            Open::Device { .. } => Tab::Device,
            Open::File { path, .. } => Tab::File(path.clone()),
            Open::Agent { id, .. } => Tab::Agent(id.clone()),
        }
    }
}

struct ThreadPanel {
    /// The project whose page this is part of.
    project: Option<ProjectId>,
    /// The card that starts a thread there.
    new_thread: Option<(Entity<NewThreadCard>, Subscription)>,
    /// Lazily constructed the first time the Files tab is opened.
    files: Option<Entity<FileTree>>,
    /// Lazily constructed the first time the Changes tab or diff is opened.
    changes: Option<Entity<ChangesView>>,
    /// Lazily constructed the first time the `/btw` side-chat tab is opened.
    btw: Option<Entity<crate::btw::BtwView>>,
    tabs: Vec<Open>,
    active: usize,
    /// Shells docked under the conversation (Ctrl+`), by reattach key.
    dock: Vec<(String, Entity<TerminalPane>)>,
    dock_active: usize,
    /// Shells left running in the daemon (after a restart) were reattached.
    terminals_restored: bool,
    /// Last finished turn we refreshed for.
    seen_turn: Option<TurnId>,
    /// The thread's working directory; changes when its worktree is created.
    cwd: String,
    /// The Device tab floating over the chat (or last floated).
    floated: Option<gpui_kit::EntityId>,
    _subs: Vec<Subscription>,
}

impl ThreadPanel {
    /// `extras`: Aere Agents' own tabs are there unasked too. Without them the panel beside a chat has what was opened in it.
    fn always(&self, extras: bool) -> &'static [Tab] {
        match self.project {
            Some(_) => BESIDE_A_PROJECT,
            None if extras => BESIDE_A_CHAT,
            None => &[],
        }
    }

    fn active_tab(&self) -> Option<&Open> {
        self.tabs.get(self.active)
    }

    /// The tab of `kind` to show: the active one if it is that kind, else
    /// the last opened.
    fn find(&self, kind: &Tab) -> Option<usize> {
        if self.active_tab().is_some_and(|t| t.kind() == *kind) {
            return Some(self.active);
        }
        self.tabs.iter().rposition(|t| t.kind() == *kind)
    }

    /// Reattach keys of every shell open, in the side panel or the dock.
    fn terminal_keys(&self) -> Vec<String> {
        let tabs = self.tabs.iter().filter_map(|t| match t {
            Open::Terminal { key, .. } => Some(key.clone()),
            _ => None,
        });
        tabs.chain(self.dock.iter().map(|(key, _)| key.clone()))
            .collect()
    }

    fn browser(&self) -> Option<Entity<page::PageView>> {
        let ix = self.find(&Tab::Browser)?;
        match &self.tabs[ix] {
            Open::Page { view } => Some(view.clone()),
            _ => None,
        }
    }
}

/// What the panel tells the workspace.
pub enum PanelEvent {
    /// A note left on a page in `thread`'s browser.
    Annotation(ThreadId, loft_protocol::PageNote),
    /// A screenshot taken in `thread`'s browser (PNG), for its composer.
    Screenshot(ThreadId, Vec<u8>),
    /// The panel was expanded to fill the window, or brought back.
    Maximized(bool),
    /// A terminal moved into the side panel: show it.
    ShowPanel,
    /// A terminal moved under the conversation: show the dock.
    ShowDock,
    /// Hide the dock (its last shell closed or moved away, or asked to).
    HideDock,
    /// The thread open beside a project's coordinator gives way to the list.
    LeaveThread,
    /// The keyboard goes back to the chat.
    ToChat,
    /// The tab that shows is closed.
    CloseShown,
    /// A thread of the project's list gets another name.
    RenameThread(ThreadId),
    /// Show or hide the dock.
    ToggleDock,
    /// `thread`'s browser left annotation mode.
    AnnotatingStopped(ThreadId),
    /// A note left on a document open in `thread`'s panel: the file's path
    /// as its tab has it, and the note.
    DocNote(ThreadId, String, docs::DocNote),
    /// Text selected in one of `thread`'s terminals, for its composer.
    AddToMessage(ThreadId, String),
    /// Float `thread`'s device over the chat (its Device tab's button).
    FloatDevice(ThreadId),
    /// A review comment added on a diff line/range in `thread`'s Changes view.
    DiffNote(ThreadId, changes::DiffNote),
    /// A review comment removed from `thread`'s Changes view.
    DiffNoteRemoved(ThreadId, u64),
    /// User clicked "Send N comments" in `thread`'s Changes view.
    SendDiffNotes(ThreadId),
    /// User clicked "Review" in `thread`'s Changes view.
    ReviewChanges(ThreadId, String, Vec<String>),
    /// Send a prompt directly to `thread` (e.g. from Verification Gates).
    SendPrompt(ThreadId, String),
}

/// Of the tab strip, and of one tab in it.
type Widths = (Pixels, Option<Pixels>);

pub struct WorkbenchPanel {
    store: Entity<AppStore>,
    threads: HashMap<ThreadId, ThreadPanel>,
    /// Artifacts that are open. One open beside several chats is the same: its page has one viewer in a window.
    artifacts: HashMap<ArtifactId, WeakEntity<ArtifactView>>,
    /// Those that were closed with a comment that isn't saved yet: it is there when they are opened again.
    unsaved: HashMap<ArtifactId, (Entity<ArtifactView>, Subscription)>,
    /// Where the + button is (its menu opens under it).
    add_anchor: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// The tab strip's scroll, kept on the active tab.
    tab_scroll: gpui_kit::ScrollHandle,
    /// The tab that was scrolled to, and the widths of the strip and of it, until they stay the same.
    shown: Option<(ThreadId, usize, Option<Widths>)>,
    /// Filling the window (the conversation is hidden).
    pub maximized: bool,
    /// The window has no room for the conversation beside the panel, so the
    /// panel has its place (set by the workspace while laying out). There
    /// is no "back beside the conversation" to offer then.
    pub(crate) cramped: bool,
    /// The panel stands beside the conversation, up to the window's upper
    /// edge: its strip is part of the title bar, and keeps this much clear
    /// for what the workspace draws in the corner.
    pub(crate) corner: Option<f32>,
    /// The terminals are out (the dock is the workspace's).
    pub(crate) dock_open: bool,
    /// A tab being renamed in place: its thread, its view, and the field.
    renaming: Option<(
        ThreadId,
        gpui_kit::EntityId,
        Entity<gpui_kit::component::input::InputState>,
        Subscription,
    )>,
    /// Listening TCP ports discovered for each thread's terminals.
    ports: HashMap<ThreadId, Vec<loft_protocol::ListeningPort>>,
    /// Background port poller; runs only while at least one terminal is open.
    ports_poll: Option<gpui_kit::Task<()>>,
}

impl gpui_kit::EventEmitter<PanelEvent> for WorkbenchPanel {}

#[cfg(all(test, feature = "test-support"))]
impl WorkbenchPanel {
    /// How many artifacts without a tab are kept for what was begun on them.
    pub(crate) fn kept_unsaved(&self) -> usize {
        self.unsaved.len()
    }

    /// The list of artifacts of a project's page.
    #[cfg(all(test, feature = "test-support"))]
    pub(crate) fn shown_list(&self) -> Option<&Entity<ThreadsView>> {
        let mut tabs = self.threads.values().flat_map(|panel| &panel.tabs);
        tabs.find_map(|tab| match tab {
            Open::Threads { view, .. } => Some(view),
            _ => None,
        })
    }

    pub(crate) fn artifacts_list(&self, cx: &gpui_kit::App) -> Option<Entity<ArtifactsView>> {
        let mut tabs = self.threads.values().flat_map(|panel| &panel.tabs);
        tabs.find_map(|tab| match tab {
            Open::Threads { view, .. } => Some(view.read(cx).artifacts()),
            _ => None,
        })
    }
}

impl WorkbenchPanel {
    pub fn new(store: Entity<AppStore>, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&store, |this, _, cx| {
            this.forget_gone_threads(cx);
            cx.notify();
        })
        .detach();
        Self {
            store,
            threads: HashMap::new(),
            artifacts: HashMap::new(),
            unsaved: HashMap::new(),
            add_anchor: Rc::default(),
            tab_scroll: gpui_kit::ScrollHandle::new(),
            shown: None,
            maximized: false,
            cramped: false,
            corner: None,
            dock_open: false,
            renaming: None,
            ports: HashMap::new(),
            ports_poll: None,
        }
    }

    fn any_terminal(&self) -> bool {
        self.threads.values().any(|p| {
            !p.dock.is_empty() || p.tabs.iter().any(|t| matches!(t, Open::Terminal { .. }))
        })
    }

    fn stop_ports_poll_if_idle(&mut self) {
        if !self.any_terminal() {
            self.ports_poll = None;
            self.ports.clear();
        }
    }

    /// Poll listening TCP ports every 4 s only while at least one terminal is
    /// open; exits cleanly when the last terminal closes so idle windows wake
    /// zero times.
    fn ensure_ports_poll(&mut self, cx: &mut Context<Self>) {
        enum Poll {
            Stop,
            Skip,
            Query(ThreadId, loft_client::Client),
        }

        if self.ports_poll.is_some() || !self.any_terminal() {
            return;
        }
        self.ports_poll = Some(cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor()
                    .timer(web_time::Duration::from_secs(4))
                    .await;
                let query = weak.update(cx, |this, cx| {
                    if !this.any_terminal() {
                        this.ports_poll = None;
                        if !this.ports.is_empty() {
                            this.ports.clear();
                            cx.notify();
                        }
                        return Poll::Stop;
                    }
                    let Some(tid) = this.store.read(cx).selected.clone() else {
                        return Poll::Skip;
                    };
                    let has_term = this.threads.get(&tid).is_some_and(|p| {
                        !p.dock.is_empty()
                            || p.tabs.iter().any(|t| matches!(t, Open::Terminal { .. }))
                    });
                    if !has_term {
                        if this.ports.remove(&tid).is_some() {
                            cx.notify();
                        }
                        return Poll::Skip;
                    }
                    match this.store.read(cx).client() {
                        Some(client) => Poll::Query(tid, client),
                        None => Poll::Skip,
                    }
                });
                let (tid, client) = match query {
                    Ok(Poll::Query(tid, client)) => (tid, client),
                    Ok(Poll::Stop) | Err(_) => break,
                    Ok(Poll::Skip) => continue,
                };
                if let Ok(Response::Ports { ports }) = client
                    .request(Request::ListPorts {
                        thread_id: tid.clone(),
                    })
                    .await
                {
                    let _ = weak.update(cx, |this, cx| {
                        let changed = this.ports.get(&tid) != Some(&ports);
                        if changed {
                            if ports.is_empty() {
                                this.ports.remove(&tid);
                            } else {
                                this.ports.insert(tid, ports);
                            }
                            cx.notify();
                        }
                    });
                }
            }
        }));
    }

    /// Discovered localhost ports for `thread_id`'s open terminals.
    pub fn thread_ports(&self, thread_id: &ThreadId) -> &[loft_protocol::ListeningPort] {
        self.ports
            .get(thread_id)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    /// Let go of what was kept for threads that are gone for good (deleted:
    /// the store has dropped them). Each kept its file tree, its changes,
    /// its open files, its shells with their scrollback and its web pages
    /// (a WebKit process apiece, still polled) for as long as the app ran.
    fn forget_gone_threads(&mut self, cx: &mut Context<Self>) {
        let gone: Vec<ThreadId> = {
            let store = self.store.read(cx);
            self.threads
                .keys()
                .filter(|id| !store.threads.contains_key(*id))
                .cloned()
                .collect()
        };
        for id in gone {
            self.ports.remove(&id);
            let Some(panel) = self.threads.remove(&id) else {
                continue;
            };
            // As closing each tab by hand would: the daemon ends the shells
            // and the pages.
            for tab in &panel.tabs {
                match tab {
                    Open::Terminal { pane, .. } => pane.update(cx, |p, cx| p.close(cx)),
                    Open::Page { view } => view.update(cx, |v, cx| v.close(cx)),
                    Open::Device { view } => view.update(cx, |v, cx| v.close(cx)),
                    Open::File { viewer, .. } => viewer.update(cx, |v, cx| v.close(cx)),
                    _ => {}
                }
            }
            for tab in &panel.tabs {
                self.keep_unsaved(tab, cx);
            }
            for (_, pane) in &panel.dock {
                pane.update(cx, |p, cx| p.close(cx));
            }
            if self.shown.as_ref().is_some_and(|(shown, ..)| *shown == id) {
                self.shown = None;
            }
        }
        self.stop_ports_poll_if_idle();
    }

    fn selected(&self, cx: &gpui_kit::App) -> Option<(ThreadId, Entity<ThreadState>)> {
        let store = self.store.read(cx);
        let id = store.selected.clone()?;
        let entity = store.threads.get(&id)?.clone();
        Some((id, entity))
    }

    fn ensure(
        &mut self,
        thread_id: &ThreadId,
        thread: &Entity<ThreadState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> &mut ThreadPanel {
        if !self.threads.contains_key(thread_id) {
            let id = thread_id.clone();
            let subs = vec![
                // Refresh already-opened files and changes views when a turn finishes.
                cx.observe_in(thread, window, move |this, thread, window, cx| {
                    this.on_thread_changed(&id, &thread, window, cx)
                }),
            ];
            let model = thread.read(cx).model.as_ref();
            let seen_turn = model
                .and_then(|m| m.last_turn())
                .filter(|t| t.status.is_terminal())
                .map(|t| t.id.clone());
            let cwd = model.map(|m| m.thread.cwd.clone()).unwrap_or_default();
            let shown = self.store.read(cx).workspace.thread(thread_id);
            let project = shown
                .filter(|t| t.is_coordinator())
                .map(|t| t.project_id.clone());
            self.threads.insert(
                thread_id.clone(),
                ThreadPanel {
                    project,
                    new_thread: None,
                    files: None,
                    changes: None,
                    btw: None,
                    tabs: Vec::new(),
                    active: 0,
                    dock: Vec::new(),
                    dock_active: 0,
                    terminals_restored: false,
                    seen_turn,
                    cwd,
                    floated: None,
                    _subs: subs,
                },
            );
            // Its browser tabs live in the daemon: show the ones it has.
            self.fetch_tabs(thread_id, window, cx);
            // The devices it showed last time, behind the tab showing.
            if self.store.read(cx).pages_allowed() {
                self.restore_device_tabs(thread_id, cx);
            }
        }
        self.threads.get_mut(thread_id).expect("inserted above")
    }

    fn ensure_files(
        &mut self,
        thread_id: &ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<FileTree>> {
        if let Some(files) = self.threads.get(thread_id).and_then(|p| p.files.clone()) {
            return Some(files);
        }
        if self.ensure_id(thread_id, window, cx).is_none() {
            return None;
        }
        let root = FsRoot::Thread(thread_id.clone());
        let files = cx.new(|cx| FileTree::new(self.store.clone(), root, cx));
        let id = thread_id.clone();
        let sub = cx.subscribe_in(
            &files,
            window,
            move |this, _, event, window, cx| match event {
                FileTreeEvent::Open(path) => this.open_file(&id, path.clone(), window, cx),
            },
        );
        if let Some(panel) = self.threads.get_mut(thread_id) {
            panel._subs.push(sub);
            panel.files = Some(files.clone());
        }
        Some(files)
    }

    fn ensure_changes(
        &mut self,
        thread_id: &ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<ChangesView>> {
        if let Some(changes) = self.threads.get(thread_id).and_then(|p| p.changes.clone()) {
            return Some(changes);
        }
        if self.ensure_id(thread_id, window, cx).is_none() {
            return None;
        }
        let changes = cx.new(|cx| ChangesView::new(self.store.clone(), thread_id.clone(), cx));
        let id = thread_id.clone();
        let sub = cx.subscribe_in(
            &changes,
            window,
            move |this, _, event, window, cx| match event {
                changes::ChangesEvent::AddNote(note) => {
                    cx.emit(PanelEvent::DiffNote(id.clone(), note.clone()))
                }
                changes::ChangesEvent::RemoveNote(note_id) => {
                    cx.emit(PanelEvent::DiffNoteRemoved(id.clone(), *note_id))
                }
                changes::ChangesEvent::SendNotes => cx.emit(PanelEvent::SendDiffNotes(id.clone())),
                changes::ChangesEvent::ReviewChanges { scope_label, files } => cx.emit(
                    PanelEvent::ReviewChanges(id.clone(), scope_label.clone(), files.clone()),
                ),
                changes::ChangesEvent::SendPrompt(prompt) => {
                    cx.emit(PanelEvent::SendPrompt(id.clone(), prompt.clone()))
                }
                changes::ChangesEvent::OpenFile(path) => {
                    this.open_file(&id, path.clone(), window, cx)
                }
            },
        );
        if let Some(panel) = self.threads.get_mut(thread_id) {
            panel._subs.push(sub);
            panel.changes = Some(changes.clone());
        }
        Some(changes)
    }

    fn ensure_btw(
        &mut self,
        thread_id: &ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<crate::btw::BtwView>> {
        if let Some(btw) = self.threads.get(thread_id).and_then(|p| p.btw.clone()) {
            return Some(btw);
        }
        if self.ensure_id(thread_id, window, cx).is_none() {
            return None;
        }
        let btw = cx
            .new(|cx| crate::btw::BtwView::new(self.store.clone(), thread_id.clone(), window, cx));
        if let Some(panel) = self.threads.get_mut(thread_id) {
            panel.btw = Some(btw.clone());
        }
        Some(btw)
    }

    fn ensure_id(
        &mut self,
        thread_id: &ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<&mut ThreadPanel> {
        let thread = self.store.read(cx).threads.get(thread_id).cloned()?;
        Some(self.ensure(thread_id, &thread, window, cx))
    }

    fn on_thread_changed(
        &mut self,
        id: &ThreadId,
        thread: &Entity<ThreadState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(model) = thread.read(cx).model.as_ref() else {
            return;
        };
        let finished = model
            .last_turn()
            .filter(|t| t.status.is_terminal())
            .map(|t| t.id.clone());
        let cwd = model.thread.cwd.clone();
        let Some(panel) = self.threads.get_mut(id) else {
            return;
        };
        // The thread moved into its new worktree: re-root everything.
        let moved = !panel.cwd.is_empty() && panel.cwd != cwd;
        panel.cwd = cwd;
        if moved {
            for tab in &panel.tabs {
                if let Open::Terminal { pane, .. } = tab {
                    pane.update(cx, |p, cx| p.restart(cx));
                }
            }
            for (_, pane) in &panel.dock {
                pane.update(cx, |p, cx| p.restart(cx));
            }
        }
        if moved || (finished.is_some() && finished != panel.seen_turn) {
            if finished.is_some() {
                panel.seen_turn = finished;
            }
            if let Some(files) = &panel.files {
                files.update(cx, |f, cx| f.refresh(cx));
            }
            if let Some(changes) = &panel.changes {
                changes.update(cx, |c, cx| c.refresh(cx));
            }
            for tab in &panel.tabs {
                if let Open::File { viewer, .. } = tab {
                    viewer.update(cx, |v, cx| v.reload(window, cx));
                }
            }
        }
    }

    // -- browser ---------------------------------------------------------------

    /// The selected thread's browser tab (opened if it has none).
    pub fn browser(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<page::PageView>> {
        let (id, _) = self.selected(cx)?;
        self.browser_for(&id, window, cx)
    }

    /// `thread_id`'s browser tab, opened (not shown) if it has none.
    pub fn browser_for(
        &mut self,
        thread_id: &ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<page::PageView>> {
        if let Some(view) = self.ensure_id(thread_id, window, cx)?.browser() {
            return Some(view);
        }
        Some(self.new_browser(thread_id, window, cx))
    }

    /// `thread_id`'s browser tab, if it has one.
    pub fn existing_browser(
        &self,
        thread_id: &ThreadId,
        _cx: &gpui_kit::App,
    ) -> Option<Entity<page::PageView>> {
        self.threads.get(thread_id)?.browser()
    }

    /// The browser tab `thread_id`'s panel shows, if it shows one.
    pub fn shown_page(&self, thread_id: &ThreadId) -> Option<Entity<page::PageView>> {
        match self.threads.get(thread_id)?.active_tab()? {
            Open::Page { view } => Some(view.clone()),
            _ => None,
        }
    }

    /// The Changes view for `thread_id`, if created.
    pub fn changes_view(&self, thread_id: &ThreadId) -> Option<Entity<ChangesView>> {
        self.threads.get(thread_id).and_then(|p| p.changes.clone())
    }

    /// Open the Changes tab for `thread_id` and run project verification gates.
    pub fn run_verify(
        &mut self,
        thread_id: &ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.add(thread_id, Tab::Changes, window, cx);
        cx.emit(PanelEvent::ShowPanel);
        if let Some(changes) = self.changes_view(thread_id) {
            changes.update(cx, |v, cx| v.trigger_verify(cx));
        }
    }

    /// The preview of the document `path` open in `thread_id`'s panel.
    pub fn doc_preview(
        &self,
        thread_id: &ThreadId,
        path: &str,
        cx: &gpui_kit::App,
    ) -> Option<Entity<docs::DocPreview>> {
        self.threads
            .get(thread_id)?
            .tabs
            .iter()
            .find_map(|tab| match tab {
                Open::File { path: p, viewer } if p == path => viewer.read(cx).doc(),
                _ => None,
            })
    }

    fn new_browser(
        &mut self,
        thread_id: &ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<page::PageView> {
        self.browser_tab(thread_id, |v| v, true, window, cx)
    }

    /// A browser tab for `thread_id`, made by `make` from a plain one, and
    /// shown (`activate`) or left behind the one showing.
    fn browser_tab(
        &mut self,
        thread_id: &ThreadId,
        make: impl FnOnce(page::PageView) -> page::PageView,
        activate: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<page::PageView> {
        let store = self.store.clone();
        let view = cx.new(|cx| make(page::PageView::new(store, thread_id.clone(), window, cx)));
        let id = thread_id.clone();
        let subs = [
            // Titles and loading state show on the tab.
            cx.observe(&view, |_, _, cx| cx.notify()),
            cx.subscribe_in(
                &view,
                window,
                move |this, _, event, window, cx| match event {
                    page::PageEvent::Note(note) => {
                        cx.emit(PanelEvent::Annotation(id.clone(), note.clone()))
                    }
                    page::PageEvent::Screenshot(png) => {
                        cx.emit(PanelEvent::Screenshot(id.clone(), png.clone()))
                    }
                    page::PageEvent::AnnotatingStopped => {
                        cx.emit(PanelEvent::AnnotatingStopped(id.clone()))
                    }
                    // Now it is known which tab it shows: show the thread's
                    // others beside it.
                    page::PageEvent::Joined => {
                        this.merge_twins(&id, cx);
                        this.fetch_tabs(&id, window, cx);
                    }
                    // (An artifact's.)
                    page::PageEvent::Drawn
                    | page::PageEvent::Link(_)
                    | page::PageEvent::Canvas(_)
                    | page::PageEvent::Escape => {}
                },
            ),
        ];
        if let Some(panel) = self.threads.get_mut(thread_id) {
            panel._subs.extend(subs);
            panel.tabs.push(Open::Page { view: view.clone() });
            if activate || panel.tabs.len() == 1 {
                panel.active = panel.tabs.len() - 1;
            }
        }
        cx.notify();
        view
    }

    /// The tab showing the thread's browser tab `id`, if this window has one.
    pub fn page_view(
        &self,
        thread_id: &ThreadId,
        id: &loft_protocol::PageId,
        cx: &gpui_kit::App,
    ) -> Option<Entity<page::PageView>> {
        self.threads
            .get(thread_id)?
            .tabs
            .iter()
            .find_map(|t| match t {
                Open::Page { view } if view.read(cx).tab_id() == Some(id) => Some(view.clone()),
                _ => None,
            })
    }

    /// The tab showing the thread's browser tab `page`, added (behind the
    /// one showing) if this window has none.
    pub fn tab_of(
        &mut self,
        thread_id: &ThreadId,
        page: loft_protocol::PageInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<page::PageView>> {
        self.ensure_id(thread_id, window, cx)?;
        if let Some(view) = self.page_view(thread_id, &page.id, cx) {
            return Some(view);
        }
        Some(self.browser_tab(thread_id, |v| v.of_tab(page), false, window, cx))
    }

    /// Show the tab of the thread's browser tab `id`.
    pub fn show_page(
        &mut self,
        thread_id: &ThreadId,
        id: &loft_protocol::PageId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ix = self.threads.get(thread_id).and_then(|panel| {
            panel.tabs.iter().position(|t| match t {
                Open::Page { view } => view.read(cx).tab_id() == Some(id),
                _ => false,
            })
        });
        if let Some(ix) = ix {
            self.activate(thread_id, ix, window, cx);
        }
    }

    /// The thread's browser tabs are `pages` now (one opened or closed in
    /// another window, by its agent, or by the daemon): this window's tabs
    /// follow. A thread this window hasn't shown yet asks when it is.
    pub fn sync_tabs(
        &mut self,
        thread_id: &ThreadId,
        pages: Vec<loft_protocol::PageInfo>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(panel) = self.threads.get(thread_id) else {
            return;
        };
        // Tabs whose page is gone, unless still asking for one.
        let gone: Vec<usize> = panel
            .tabs
            .iter()
            .enumerate()
            .filter_map(|(ix, t)| match t {
                Open::Page { view } => {
                    let v = view.read(cx);
                    let id = v.tab_id()?;
                    (!v.is_opening() && !pages.iter().any(|p| &p.id == id)).then_some(ix)
                }
                _ => None,
            })
            .collect();
        for ix in gone.into_iter().rev() {
            self.drop_tab(thread_id, ix, cx);
        }
        // A tab that would join the thread's but hasn't asked yet (it
        // hasn't been shown): it shows the newest one no tab here shows.
        let unbound: Vec<Entity<page::PageView>> = self
            .threads
            .get(thread_id)
            .map(|panel| {
                panel
                    .tabs
                    .iter()
                    .filter_map(|t| match t {
                        Open::Page { view } => {
                            let v = view.read(cx);
                            (v.tab_id().is_none() && !v.wants_new_tab() && !v.is_opening())
                                .then(|| view.clone())
                        }
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        for view in unbound {
            let free = pages
                .iter()
                .rev()
                .find(|p| self.page_view(thread_id, &p.id, cx).is_none())
                .cloned();
            if let Some(page) = free {
                view.update(cx, |v, cx| v.bind(page, cx));
            }
        }
        let order: Vec<loft_protocol::PageId> = pages.iter().map(|p| p.id.clone()).collect();
        for page in pages {
            match self.page_view(thread_id, &page.id, cx) {
                Some(view) => view.update(cx, |v, cx| v.set_known(page, cx)),
                None => {
                    self.browser_tab(thread_id, |v| v.of_tab(page), false, window, cx);
                }
            }
        }
        self.order_tabs(thread_id, &order, cx);
        cx.notify();
    }

    /// Two tabs here showing the same one of the thread's (one joined a
    /// tab another had been made for meanwhile): keep the one showing.
    fn merge_twins(&mut self, thread_id: &ThreadId, cx: &mut Context<Self>) {
        loop {
            let Some(panel) = self.threads.get(thread_id) else {
                return;
            };
            let ids: Vec<Option<loft_protocol::PageId>> = panel
                .tabs
                .iter()
                .map(|t| match t {
                    Open::Page { view } => view.read(cx).tab_id().cloned(),
                    _ => None,
                })
                .collect();
            let twin = ids.iter().enumerate().find_map(|(ix, id)| {
                let id = id.as_ref()?;
                let other = ids
                    .iter()
                    .enumerate()
                    .position(|(jx, o)| jx != ix && o.as_ref() == Some(id))?;
                // Drop whichever isn't showing.
                Some(if ix == panel.active { other } else { ix })
            });
            match twin {
                Some(ix) => self.drop_tab(thread_id, ix, cx),
                None => return,
            }
        }
    }

    /// Put the thread's browser tabs in the daemon's order (oldest first),
    /// in the places browser tabs have; the other tabs stay where they are,
    /// and the one showing stays showing.
    fn order_tabs(
        &mut self,
        thread_id: &ThreadId,
        order: &[loft_protocol::PageId],
        cx: &mut Context<Self>,
    ) {
        let Some(panel) = self.threads.get_mut(thread_id) else {
            return;
        };
        let rank = |t: &Open, cx: &Context<Self>| match t {
            Open::Page { view } => view
                .read(cx)
                .tab_id()
                .and_then(|id| order.iter().position(|o| o == id))
                .unwrap_or(usize::MAX),
            _ => usize::MAX,
        };
        let slots: Vec<usize> = (0..panel.tabs.len())
            .filter(|&ix| matches!(panel.tabs[ix], Open::Page { .. }))
            .collect();
        let mut ranked: Vec<(usize, usize)> = slots
            .iter()
            .map(|&ix| (rank(&panel.tabs[ix], cx), ix))
            .collect();
        ranked.sort_by_key(|&(rank, ix)| (rank, ix));
        if ranked.iter().map(|&(_, ix)| ix).eq(slots.iter().copied()) {
            return;
        }
        let active = panel.active;
        let mut taken: Vec<Option<Open>> = panel.tabs.drain(..).map(Some).collect();
        let mut placed: Vec<Option<Open>> = taken.iter().map(|_| None).collect();
        let mut new_active = active;
        for (slot, &(_, from)) in slots.iter().zip(&ranked) {
            if from == active {
                new_active = *slot;
            }
            placed[*slot] = taken[from].take();
        }
        for (ix, tab) in taken.into_iter().enumerate() {
            if let Some(tab) = tab {
                placed[ix] = Some(tab);
            }
        }
        panel.tabs = placed.into_iter().flatten().collect();
        panel.active = new_active;
    }

    /// Take tab `ix` away without closing what it shows (it closed
    /// elsewhere).
    fn drop_tab(&mut self, thread_id: &ThreadId, ix: usize, cx: &mut Context<Self>) {
        let Some(panel) = self.threads.get_mut(thread_id) else {
            return;
        };
        if ix >= panel.tabs.len() {
            return;
        }
        panel.tabs.remove(ix);
        if panel.active > ix || panel.active >= panel.tabs.len() {
            panel.active = panel.active.saturating_sub(1);
        }
        cx.notify();
    }

    /// Ask the daemon which browser tabs the thread has, and show them.
    fn fetch_tabs(&mut self, thread_id: &ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(client) = self.store.read(cx).client() else {
            return;
        };
        if !self.store.read(cx).pages_allowed() {
            return;
        }
        let asked = client.request(Request::PageList {
            thread_id: thread_id.clone(),
        });
        let id = thread_id.clone();
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Response::Pages { pages }) = asked.await {
                let _ = this.update_here(cx, |this, window, cx| {
                    this.sync_tabs(&id, pages, window, cx)
                });
            }
        })
        .detach();
    }

    // -- terminals -------------------------------------------------------------

    /// A new shell for `thread_id`, in the side panel or the dock. The
    /// first one takes the thread's main key (reattaching its shell).
    fn new_terminal(
        &mut self,
        thread_id: &ThreadId,
        docked: bool,
        focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let base = format!("thread:{}", thread_id.as_str());
        let Some(panel) = self.threads.get(thread_id) else {
            return;
        };
        let key = next_terminal_key(&base, &panel.terminal_keys());
        let restore = !panel.terminals_restored;
        let pane = self.make_terminal(thread_id, key.clone(), window, cx);
        if let Some(panel) = self.threads.get_mut(thread_id) {
            if docked {
                panel.dock.push((key, pane.clone()));
                panel.dock_active = panel.dock.len() - 1;
            } else {
                panel.tabs.push(Open::Terminal {
                    key,
                    pane: pane.clone(),
                });
                panel.active = panel.tabs.len() - 1;
            }
        }
        self.ensure_ports_poll(cx);
        if focus {
            focus_terminal(&pane, window, cx);
        }
        cx.notify();
        if restore {
            self.restore_terminals(thread_id, base, window, cx);
        }
    }

    fn make_terminal(
        &mut self,
        thread_id: &ThreadId,
        key: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TerminalPane> {
        let store = self.store.clone();
        let root = FsRoot::Thread(thread_id.clone());
        let pane = cx.new(|cx| TerminalPane::new(store, root, key, window, cx));
        let sub = cx.observe(&pane, |_, _, cx| cx.notify());
        let id = thread_id.clone();
        let to_message = cx.subscribe(&pane, move |_, _, event: &terminal::AddToMessage, cx| {
            cx.emit(PanelEvent::AddToMessage(id.clone(), event.0.clone()))
        });
        if let Some(panel) = self.threads.get_mut(thread_id) {
            panel._subs.push(sub);
            panel._subs.push(to_message);
        }
        pane
    }

    fn push_terminal(
        &mut self,
        thread_id: &ThreadId,
        key: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane = self.make_terminal(thread_id, key.clone(), window, cx);
        if let Some(panel) = self.threads.get_mut(thread_id) {
            panel.tabs.push(Open::Terminal {
                key,
                pane: pane.clone(),
            });
            panel.active = panel.tabs.len() - 1;
        }
        self.ensure_ports_poll(cx);
        focus_terminal(&pane, window, cx);
        cx.notify();
    }

    /// Extra shells still running in the daemon (after a UI restart) come
    /// back as tabs.
    fn restore_terminals(
        &mut self,
        thread_id: &ThreadId,
        base: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(panel) = self.threads.get_mut(thread_id) {
            panel.terminals_restored = true;
        }
        let Some(client) = self.store.read(cx).client() else {
            return;
        };
        let body = Request::ListTerminals {
            key_prefix: format!("{base}#"),
        };
        let id = thread_id.clone();
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Response::Terminals { terminals }) = client.request(body).await {
                let _ = this.update_here(cx, |this, window, cx| {
                    let Some(panel) = this.threads.get(&id) else {
                        return;
                    };
                    let active = panel.active;
                    let open = panel.terminal_keys();
                    for key in terminals.into_iter().filter_map(|t| t.key) {
                        if !open.contains(&key) {
                            this.push_terminal(&id, key, window, cx);
                        }
                    }
                    if let Some(panel) = this.threads.get_mut(&id) {
                        panel.active = active;
                    }
                });
            }
        })
        .detach();
    }

    // -- tabs ------------------------------------------------------------------

    /// Show a tab of `kind` for the selected thread: the one already open,
    /// else a new one.
    pub fn show(&mut self, kind: Tab, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, thread)) = self.selected(cx) else {
            return;
        };
        let panel = self.ensure(&id, &thread, window, cx);
        // (All the artifacts are a way to look at the list.)
        let is_grid = kind == Tab::Artifacts;
        let kind = if is_grid { Tab::Threads } else { kind };
        match panel.find(&kind) {
            Some(ix) => self.activate(&id, ix, window, cx),
            None => self.add(&id, kind, window, cx),
        }
        if is_grid && let Some(list) = self.threads_list(window, cx) {
            list.update(cx, |list, cx| list.show_grid(true, cx));
        }
    }

    /// The list of the project whose page shows.
    pub(crate) fn threads_list(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<ThreadsView>> {
        let (id, thread) = self.selected(cx)?;
        thread.read(cx).model.as_ref()?;
        let panel = self.ensure(&id, &thread, window, cx);
        let project = panel.project.clone()?;
        let there = panel.tabs.iter().find_map(|tab| match tab {
            Open::Threads { view, .. } => Some(view.clone()),
            _ => None,
        });
        if there.is_some() {
            return there;
        }
        let store = self.store.clone();
        let view = cx.new(|cx| ThreadsView::new(store, project, window, cx));
        let watch = cx.subscribe_in(&view, window, |this, _, event, window, cx| match event {
            ListEvent::Leave => cx.emit(PanelEvent::ToChat),
            ListEvent::AskForThread => this.open_new_thread(window, cx),
            ListEvent::Rename(id) => cx.emit(PanelEvent::RenameThread(id.clone())),
        });
        let panel = self.threads.get_mut(&id)?;
        panel.tabs.push(Open::Threads {
            view: view.clone(),
            _sub: watch,
        });
        Some(view)
    }

    fn new_thread_card(&self, cx: &gpui_kit::App) -> Option<Entity<NewThreadCard>> {
        let id = self.store.read(cx).selected.as_ref()?;
        let (card, _) = self.threads.get(id)?.new_thread.as_ref()?;
        Some(card.clone())
    }

    /// The card for another thread, over the project's list.
    pub(crate) fn open_new_thread(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show(Tab::Threads, window, cx);
        let Some(id) = self.store.read(cx).selected.clone() else {
            return;
        };
        let Some(panel) = self.threads.get(&id) else {
            return;
        };
        let Some(project) = panel.project.clone() else {
            return;
        };
        if panel.new_thread.is_none() {
            let store = self.store.clone();
            let card = cx.new(|cx| NewThreadCard::new(store, project, window, cx));
            let watch = cx.subscribe(&card, |this, card, event, cx| match event {
                CardEvent::Left => cx.emit(PanelEvent::ToChat),
                CardEvent::CameBack => this.show_list_of(&card, cx),
            });
            let panel = self.threads.get_mut(&id).expect("it is there");
            panel.new_thread = Some((card, watch));
        }
        if let Some(card) = self.new_thread_card(cx) {
            card.update(cx, |card, cx| card.open(window, cx));
        }
        cx.notify();
    }

    /// The list lies under `card`, whatever the page showed.
    fn show_list_of(&mut self, card: &Entity<NewThreadCard>, cx: &mut Context<Self>) {
        let is_its = |p: &&mut ThreadPanel| p.new_thread.as_ref().is_some_and(|(c, _)| c == card);
        if let Some(panel) = self.threads.values_mut().find(is_its)
            && let Some(ix) = panel.find(&Tab::Threads)
        {
            panel.active = ix;
            cx.notify();
        }
    }

    /// Whether it was open.
    pub(crate) fn close_new_thread(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let card = self.new_thread_card(cx);
        let Some(card) = card.filter(|card| card.read(cx).is_open()) else {
            return false;
        };
        card.update(cx, |card, cx| card.close(window, cx));
        cx.notify();
        true
    }

    /// The artifact that shows is put away, and the list is there again.
    pub(crate) fn close_artifact(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(id) = self.store.read(cx).selected.clone() else {
            return false;
        };
        let Some(panel) = self.threads.get(&id) else {
            return false;
        };
        let at = panel.active;
        if panel.project.is_none() || !matches!(panel.active_tab(), Some(Open::Artifact { .. })) {
            return false;
        }
        self.close(&id, at, cx);
        self.show(Tab::Threads, window, cx);
        true
    }

    /// Open a new tab of `kind` for the selected thread, as its + menu does.
    pub fn add_tab(&mut self, kind: Tab, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((id, _)) = self.selected(cx) {
            self.add(&id, kind, window, cx);
        }
    }

    /// Open a new tab of `kind` (Files and Changes exist once).
    fn add(
        &mut self,
        thread_id: &ThreadId,
        kind: Tab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(panel) = self.ensure_id(thread_id, window, cx) else {
            return;
        };
        match kind {
            // (Only a project's page has them.)
            Tab::Threads | Tab::Artifacts => {
                self.threads_list(window, cx);
                let panel = self.threads.get(thread_id);
                if let Some(ix) = panel.and_then(|p| p.find(&Tab::Threads)) {
                    self.activate(thread_id, ix, window, cx);
                }
            }
            Tab::Context => {
                let Some(project) = panel.project.clone() else {
                    return;
                };
                match panel.tabs.iter().position(|t| t.kind() == kind) {
                    Some(ix) => self.activate(thread_id, ix, window, cx),
                    None => {
                        let store = self.store.clone();
                        let view = cx.new(|cx| ContextView::new(store, project, window, cx));
                        let tab = Open::Context(view);
                        let panel = self.threads.get_mut(thread_id).expect("ensured above");
                        panel.tabs.push(tab);
                        panel.active = panel.tabs.len() - 1;
                    }
                }
            }
            Tab::Files | Tab::Changes | Tab::Btw => {
                if let Some(ix) = panel.tabs.iter().position(|t| t.kind() == kind) {
                    self.activate(thread_id, ix, window, cx);
                    return;
                }
                match kind {
                    Tab::Files => {
                        self.ensure_files(thread_id, window, cx);
                    }
                    Tab::Changes => {
                        self.ensure_changes(thread_id, window, cx);
                    }
                    Tab::Btw => {
                        self.ensure_btw(thread_id, window, cx);
                    }
                    _ => unreachable!(),
                }
                if let Some(panel) = self.threads.get_mut(thread_id) {
                    panel.tabs.push(match kind {
                        Tab::Files => Open::Files,
                        Tab::Changes => Open::Changes,
                        Tab::Btw => Open::Btw,
                        _ => unreachable!(),
                    });
                    panel.active = panel.tabs.len() - 1;
                }
            }
            Tab::Terminal => self.new_terminal(thread_id, false, true, window, cx),
            // Another of the thread's tabs in the daemon's browser.
            Tab::Browser => {
                let fresh = panel.tabs.iter().any(|t| t.kind() == kind);
                let view = self.browser_tab(
                    thread_id,
                    |v| if fresh { v.new_tab() } else { v },
                    true,
                    window,
                    cx,
                );
                // A blank tab waits for an address; one with a home page
                // (or one already open elsewhere) shows where it is.
                view.update(cx, |v, _| v.focus_address_if_blank());
            }
            Tab::Device => self.add_device_tab(thread_id, cx),
            Tab::File(path) => self.open_file(thread_id, path, window, cx),
            Tab::Agent(id) => self.open_agent(thread_id, id, window, cx),
            Tab::Artifact(id) => self.open_artifact(thread_id, id, window, cx),
        }
        cx.notify();
    }

    fn activate(
        &mut self,
        thread_id: &ThreadId,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(panel) = self.threads.get_mut(thread_id) else {
            return;
        };
        if ix >= panel.tabs.len() {
            return;
        }
        // Notes are per page: stop annotating the page we leave.
        if ix != panel.active
            && let Some(Open::Page { view }) = panel.tabs.get(panel.active)
        {
            view.update(cx, |b, cx| b.set_annotating(false, cx));
        }
        // Only the Device tab showing streams.
        let left = panel.active;
        if ix != left {
            self.rest_device(thread_id, left, cx);
        }
        let Some(panel) = self.threads.get_mut(thread_id) else {
            return;
        };
        panel.active = ix;
        let is_list = matches!(panel.tabs[ix], Open::Threads { .. });
        if let Open::Terminal { pane, .. } = &panel.tabs[ix] {
            focus_terminal(pane, window, cx);
        }
        // (It hangs over the list.)
        if !is_list {
            self.close_new_thread(window, cx);
        }
        cx.notify();
    }

    /// What was begun on an artifact outlives its last tab, until it is saved.
    fn keep_unsaved(&mut self, closed: &Open, cx: &mut Context<Self>) {
        let Open::Artifact { id, view, .. } = closed else {
            return;
        };
        self.lets_go(id, view, cx);
    }

    /// Nothing shows this one any more, but perhaps a tab.
    pub(crate) fn lets_go(
        &mut self,
        id: &ArtifactId,
        view: &Entity<ArtifactView>,
        cx: &mut Context<Self>,
    ) {
        let kind = Tab::Artifact(id.clone());
        let mut tabs = self.threads.values().flat_map(|panel| &panel.tabs);
        if !view.read(cx).has_unsaved(cx) || tabs.any(|tab| tab.kind() == kind) {
            return;
        }
        view.update(cx, |view, _| view.rests());
        let of = id.clone();
        let sub = cx.observe(view, move |this, view, cx| {
            if !view.read(cx).has_unsaved(cx) {
                this.unsaved.remove(&of);
            }
        });
        self.unsaved.insert(id.clone(), (view.clone(), sub));
    }

    fn close(&mut self, thread_id: &ThreadId, ix: usize, cx: &mut Context<Self>) {
        let Some(panel) = self.threads.get_mut(thread_id) else {
            return;
        };
        if ix >= panel.tabs.len() {
            return;
        }
        let tab = panel.tabs.remove(ix);
        if let Open::Terminal { pane, .. } = &tab {
            pane.update(cx, |p, cx| p.close(cx));
        }
        if let Open::Page { view } = &tab {
            view.update(cx, |v, cx| v.close(cx));
        }
        if let Open::File { viewer, .. } = &tab {
            viewer.update(cx, |v, cx| v.close(cx));
        }
        // Closing the tab leaves the device running; nor is it shown
        // again next time.
        if let Open::Device { view } = &tab {
            view.update(cx, |v, cx| v.close(cx));
            if panel.floated == Some(view.entity_id()) {
                panel.floated = None;
            }
            self.save_device_tabs(thread_id, cx);
        }
        self.keep_unsaved(&tab, cx);
        let Some(panel) = self.threads.get_mut(thread_id) else {
            return;
        };
        if panel.active > ix || panel.active >= panel.tabs.len() {
            panel.active = panel.active.saturating_sub(1);
        }
        self.stop_ports_poll_if_idle();
        cx.notify();
    }

    /// Show what one turn changed in the Changes tab (at `path`, if set).
    pub fn open_turn_diff(
        &mut self,
        thread_id: &ThreadId,
        turn_id: loft_protocol::TurnId,
        path: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(changes) = self.ensure_changes(thread_id, window, cx) else {
            return;
        };
        changes.update(cx, |c, cx| c.show_turn(turn_id, path, cx));
        self.add(thread_id, Tab::Changes, window, cx);
    }

    /// Open the `/btw` side-chat tab in the right panel, optionally sending
    /// `question` immediately.
    pub fn open_btw(
        &mut self,
        thread_id: &ThreadId,
        question: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.add(thread_id, Tab::Btw, window, cx);
        if let Some(btw) = self.ensure_btw(thread_id, window, cx) {
            btw.update(cx, |v, cx| match question {
                Some(q) => v.ask_question(q, window, cx),
                None => v.focus_input(window, cx),
            });
        }
    }

    pub fn open_file(
        &mut self,
        thread_id: &ThreadId,
        rel_path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let store = self.store.clone();
        let Some(panel) = self.ensure_id(thread_id, window, cx) else {
            return;
        };
        let at = panel
            .tabs
            .iter()
            .position(|t| matches!(t, Open::File { path, .. } if *path == rel_path));
        panel.active = match at {
            Some(ix) => ix,
            None => {
                let root = FsRoot::Thread(thread_id.clone());
                let path = rel_path.clone();
                let viewer = cx.new(|cx| FileViewer::new(store, root, path, window, cx));
                let (thread, file) = (thread_id.clone(), rel_path.clone());
                cx.subscribe(
                    &viewer,
                    move |this, _, event: &viewer::ViewerEvent, cx| match event {
                        viewer::ViewerEvent::Note(note) => {
                            cx.emit(PanelEvent::DocNote(
                                thread.clone(),
                                file.clone(),
                                note.clone(),
                            ));
                        }
                        viewer::ViewerEvent::Saved => {
                            if let Some(changes) = this.changes_view(&thread) {
                                changes.update(cx, |c, cx| c.refresh(cx));
                            }
                        }
                    },
                )
                .detach();
                panel.tabs.push(Open::File {
                    path: rel_path,
                    viewer,
                });
                panel.tabs.len() - 1
            }
        };
        cx.notify();
    }

    pub fn open_agent(
        &mut self,
        thread_id: &ThreadId,
        item_id: ItemId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let store = self.store.clone();
        let Some(panel) = self.ensure_id(thread_id, window, cx) else {
            return;
        };
        let at = panel
            .tabs
            .iter()
            .position(|t| matches!(t, Open::Agent { id, .. } if *id == item_id));
        panel.active = match at {
            Some(ix) => ix,
            None => {
                let (t, i) = (thread_id.clone(), item_id.clone());
                let view = cx.new(|cx| AgentView::new(store, t, i, cx));
                panel.tabs.push(Open::Agent { id: item_id, view });
                panel.tabs.len() - 1
            }
        };
        cx.notify();
    }

    /// What shows this artifact in the window, wherever it stands.
    pub(crate) fn artifact_view(
        &mut self,
        id: &ArtifactId,
        cx: &mut Context<Self>,
    ) -> Entity<ArtifactView> {
        let (store, of) = (self.store.clone(), id.clone());
        self.artifacts.retain(|_, view| view.upgrade().is_some());
        let view = self.artifacts.get(id).and_then(WeakEntity::upgrade);
        let view = view.unwrap_or_else(|| cx.new(|cx| ArtifactView::new(store, of, cx)));
        self.artifacts.insert(id.clone(), view.downgrade());
        self.unsaved.remove(id);
        view
    }

    /// An artifact beside the chat, once.
    pub(crate) fn open_artifact(
        &mut self,
        thread_id: &ThreadId,
        id: ArtifactId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.ensure_id(thread_id, window, cx).is_none() {
            return;
        }
        let view = self.artifact_view(&id, cx);
        let Some(panel) = self.threads.get_mut(thread_id) else {
            return;
        };
        let kind = Tab::Artifact(id.clone());
        let at = panel.tabs.iter().position(|tab| tab.kind() == kind);
        panel.active = at.unwrap_or_else(|| {
            let thread = thread_id.clone();
            let _subs = [
                // Its tab says what it is called.
                cx.observe(&view, |_, _, cx| cx.notify()),
                cx.subscribe(&view, move |this, view, event, cx| {
                    if this.artifact_shown(&thread) != Some(&view) {
                        return;
                    }
                    match event {
                        DesignEvent::Writes => cx.emit(PanelEvent::ToChat),
                        DesignEvent::Escaped => cx.emit(PanelEvent::CloseShown),
                    }
                }),
            ];
            panel.tabs.push(Open::Artifact { id, view, _subs });
            panel.tabs.len() - 1
        });
        cx.notify();
    }

    /// The artifact that `thread_id`'s panel shows.
    pub(crate) fn artifact_shown(&self, thread_id: &ThreadId) -> Option<&Entity<ArtifactView>> {
        match self.threads.get(thread_id)?.active_tab()? {
            Open::Artifact { view, .. } => Some(view),
            _ => None,
        }
    }

    pub fn set_maximized(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.maximized != on {
            self.maximized = on;
            cx.emit(PanelEvent::Maximized(on));
            cx.notify();
        }
    }

    /// Close the tab that shows, unless it is one that a project's page always has. Whether it was closed.
    pub(crate) fn close_shown(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(id) = self.store.read(cx).selected.clone() else {
            return false;
        };
        let Some(panel) = self.threads.get(&id) else {
            return false;
        };
        let shown = panel.active_tab().map(Open::kind);
        if shown.is_none_or(|kind| BESIDE_A_PROJECT.contains(&kind)) {
            return false;
        }
        self.close(&id, panel.active, cx);
        true
    }

    /// What shows is made to be looked at, with more room than a list needs.
    pub(crate) fn shows_made(&self, cx: &gpui_kit::App) -> bool {
        let tab = self.active_tab(cx);
        tab.is_some_and(|tab| !BESIDE_A_PROJECT.contains(&tab))
    }

    /// Whether the selected chat has anything to show here. (A project's page always has.)
    pub(crate) fn has_tabs(&self, cx: &gpui_kit::App) -> bool {
        let id = self.store.read(cx).selected.as_ref();
        let panel = id.and_then(|id| self.threads.get(id));
        panel.is_some_and(|panel| !panel.tabs.is_empty())
            || self.store.read(cx).project_shown().is_some()
    }

    /// The kind of tab showing for the selected thread.
    pub fn active_tab(&self, cx: &gpui_kit::App) -> Option<Tab> {
        let id = self.store.read(cx).selected.clone()?;
        self.threads.get(&id)?.active_tab().map(Open::kind)
    }

    /// Close every tab of `thread_id` for which `pred(index)` holds.
    fn close_where(
        &mut self,
        thread_id: &ThreadId,
        pred: impl Fn(usize) -> bool,
        cx: &mut Context<Self>,
    ) {
        let count = self.threads.get(thread_id).map_or(0, |p| p.tabs.len());
        for ix in (0..count).rev() {
            if pred(ix) {
                self.close(thread_id, ix, cx);
            }
        }
    }

    /// Right-click on a tab: close it, the others, those to its right, or all.
    fn tab_menu(
        &mut self,
        thread_id: &ThreadId,
        ix: usize,
        at: gpui_kit::Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use loft_browser::menu::{self, Entry};
        let Some(panel) = self.threads.get(thread_id) else {
            return;
        };
        let kinds = kinds(&panel.tabs);
        // What a project's page has the panel for is always there.
        let stays = |kind: &Tab| BESIDE_A_PROJECT.contains(kind);
        if kinds.get(ix).is_some_and(stays) {
            return;
        }
        let right = right_of(&kinds, panel.always(crate::theme::extras(cx)), ix);
        let all: Vec<usize> = (0..kinds.len()).filter(|i| !stays(&kinds[*i])).collect();
        let panel = cx.weak_entity();
        let item = |label: &str, icon: IconName, close: Vec<usize>| {
            let (panel, id) = (panel.clone(), thread_id.clone());
            let none = close.is_empty();
            Entry::item(label.to_owned(), icon, move |cx| {
                _ = panel.update(cx, |p, cx| p.close_where(&id, |i| close.contains(&i), cx));
            })
            .disabled(none)
        };
        let others = all.iter().copied().filter(|i| *i != ix).collect();
        let mut entries = vec![
            item("Close", IconName::X, vec![ix]),
            item("Close Others", IconName::Minus, others),
            item("Close to the Right", IconName::ArrowRight, right),
            Entry::Separator,
            item("Close All", IconName::Trash, all),
        ];
        // A shell can move under the conversation.
        if let Some(Open::Terminal { .. }) =
            self.threads.get(thread_id).and_then(|p| p.tabs.get(ix))
        {
            let (panel, id, handle) = (panel.clone(), thread_id.clone(), window.window_handle());
            entries.insert(
                0,
                Entry::item(
                    "Move to Bottom Panel".to_owned(),
                    IconName::PanelBottom,
                    move |cx| {
                        let (panel, id) = (panel.clone(), id.clone());
                        let _ = handle.update(cx, move |_, window, cx| {
                            _ = panel.update(cx, |p, cx| p.move_to_dock(&id, ix, window, cx));
                        });
                    },
                ),
            );
            entries.insert(1, Entry::Separator);
        }
        // A Device tab can be renamed.
        if let Some(Open::Device { .. }) = self.threads.get(thread_id).and_then(|p| p.tabs.get(ix))
        {
            let (panel, id, handle) = (panel.clone(), thread_id.clone(), window.window_handle());
            entries.insert(
                0,
                Entry::item("Rename…".to_owned(), IconName::Pencil, move |cx| {
                    let (panel, id) = (panel.clone(), id.clone());
                    let _ = handle.update(cx, move |_, window, cx| {
                        _ = panel.update(cx, |p, cx| p.start_rename(&id, ix, window, cx));
                    });
                }),
            );
            entries.insert(1, Entry::Separator);
        }
        // A page tab also offers a reload.
        if let Some(Open::Page { view }) = self.threads.get(thread_id).and_then(|p| p.tabs.get(ix))
        {
            let view = view.downgrade();
            entries.insert(
                0,
                Entry::item("Reload Page".to_owned(), IconName::RotateCw, move |cx| {
                    _ = view.update(cx, |b, cx| b.reload(cx));
                }),
            );
            entries.insert(1, Entry::Separator);
        }
        menu::open_at(window, at, entries, cx);
    }

    /// An open tab in the strip.
    fn tab(
        &self,
        thread_id: &ThreadId,
        ix: usize,
        renaming: Option<Entity<gpui_kit::component::input::InputState>>,
        touch: bool,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let panel = &self.threads[thread_id];
        let active = ix == panel.active;
        let tab = &panel.tabs[ix];
        // There anyway: nothing to close, and its name says it all.
        let kind = tab.kind();
        let always = kind != Tab::Browser && panel.always(crate::theme::extras(cx)).contains(&kind);
        let is_device = matches!(tab, Open::Device { .. });
        let (icon, label) = tab_face(tab, p, cx);
        let name = label.clone();
        let label = match renaming {
            Some(field) => div()
                .min_w_0()
                .on_key_down(cx.listener(|this, e: &gpui_kit::KeyDownEvent, _, cx| {
                    if e.keystroke.key == "escape" {
                        cx.stop_propagation();
                        this.finish_rename(false, cx);
                    }
                }))
                .child(
                    gpui_kit::component::input::Input::new(&field)
                        .xsmall()
                        .appearance(false),
                ),
            None => div()
                .min_w_0()
                .relative()
                .child(div().truncate().child(label))
                .when(active, |d| d.child(crate::ink::underline(p))),
        };
        let (tid, cid, mid) = (thread_id.clone(), thread_id.clone(), thread_id.clone());
        let on_project = panel.project.is_some();
        let shape = if on_project { project_tab } else { tab_shape };
        let shape = shape(SharedString::from(format!("panel-tab-{ix}")), active, p);
        // Pressed again it puts the thread that stands over the list away.
        let is_list = kind == Tab::Threads;
        #[cfg(all(test, feature = "test-support"))]
        let shape = shape.debug_selector(|| format!("tab {}", tab_face(tab, p, cx).1));
        let x = div().id(SharedString::from(format!("panel-tab-x-{ix}")));
        #[cfg(all(test, feature = "test-support"))]
        let x = x.debug_selector(|| format!("close tab {}", tab_face(tab, p, cx).1));
        shape
            .says(name.clone())
            .role(gpui_kit::Role::Tab)
            .aria_selected(active)
            .when(!always, |d| {
                d.pr(px(4.)).child(div().flex_none().child(icon))
            })
            .child(label)
            .when(!always, |d| {
                d.child(
                    x.flex_none()
                        .p(px(2.))
                        .rounded(px(4.))
                        .when(!touch, |d| crate::reader::under_pointer(d, "panel-tab"))
                        .hover(|d| d.bg(p.hover))
                        .says(format!("Close {name}"))
                        .child(Icon::new(IconName::X).xsmall())
                        .claims_press()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.close(&cid, ix, cx);
                        })),
                )
            })
            .on_click(
                cx.listener(move |this, e: &gpui_kit::ClickEvent, window, cx| {
                    if is_list && active && this.store.read(cx).thread_beside().is_some() {
                        cx.emit(PanelEvent::LeaveThread);
                        return;
                    }
                    // A Device tab is renamed with a double-click.
                    if is_device && e.click_count() == 2 {
                        this.start_rename(&tid, ix, window, cx);
                    } else {
                        this.activate(&tid, ix, window, cx);
                    }
                }),
            )
            .on_mouse_down(
                gpui_kit::MouseButton::Right,
                cx.listener(move |this, event: &gpui_kit::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.tab_menu(&mid, ix, event.position, window, cx);
                }),
            )
            .into_any_element()
    }

    /// The + menu: open a new tab of any kind.
    fn add_menu(&self, thread_id: &ThreadId, window: &Window, cx: &mut Context<Self>) {
        use loft_browser::menu::{self, Entry};
        let Some(at) = self.add_anchor.get() else {
            return;
        };
        let (panel, handle) = (cx.weak_entity(), window.window_handle());
        let item = |label: &str, icon: IconName, key: char, kind: Tab| {
            let (panel, id) = (panel.clone(), thread_id.clone());
            Entry::item(label.to_owned(), icon, move |cx| {
                let (panel, id, kind) = (panel.clone(), id.clone(), kind.clone());
                let _ = handle.update(cx, move |_, window, cx| {
                    _ = panel.update(cx, |p, cx| p.add(&id, kind, window, cx));
                });
            })
            .shortcut(key)
        };
        let mut entries = vec![
            item("Browser", IconName::Globe, 'b', Tab::Browser),
            item("Terminal", IconName::SquareTerminal, 't', Tab::Terminal),
            item("Files", IconName::FolderTree, 'f', Tab::Files),
            item("Changes", IconName::GitCompare, 'd', Tab::Changes),
            item("Side-chat (/btw)", IconName::Sparkles, '/', Tab::Btw),
        ];
        if self.store.read(cx).pages_allowed() {
            entries.insert(1, item("Device", IconName::Smartphone, 'p', Tab::Device));
        }
        let project = self.threads.get(thread_id).and_then(|p| p.project.clone());
        if let Some(project) = project {
            let store = self.store.downgrade();
            let new = Entry::item("New Thread", IconName::SquarePen, move |cx| {
                let project = project.clone();
                _ = store.update(cx, |s, cx| s.new_thread(project, None, cx));
            });
            entries.splice(0..0, [new, Entry::Separator]);
        }
        menu::open(window, at, entries, cx);
    }
}

/// The tabs that are there beside a chat, whether they were opened or not.
const BESIDE_A_CHAT: &[Tab] = &[Tab::Changes, Tab::Files, Tab::Browser];
/// And beside a project's coordinator.
const BESIDE_A_PROJECT: &[Tab] = &[Tab::Threads, Tab::Context];

/// The tabs as the strip has them: those of `always` first, there
/// even while nothing of the kind is open (`Err`), then the others.
fn strip_order(open: &[Tab], always: &[Tab]) -> Vec<Result<usize, Tab>> {
    let of = |kind: &Tab| {
        (0..open.len())
            .filter(|ix| open[*ix] == *kind)
            .collect::<Vec<_>>()
    };
    let mut order = Vec::with_capacity(open.len() + always.len());
    for kind in always {
        let there = of(kind);
        if there.is_empty() {
            order.push(Err(kind.clone()));
        }
        order.extend(there.into_iter().map(Ok));
    }
    order.extend(
        (0..open.len())
            .filter(|ix| !always.contains(&open[*ix]))
            .map(Ok),
    );
    order
}

fn kinds(tabs: &[Open]) -> Vec<Tab> {
    tabs.iter().map(Open::kind).collect()
}

/// The open tabs that stand right of tab `ix` in the strip.
fn right_of(open: &[Tab], always: &[Tab], ix: usize) -> Vec<usize> {
    (strip_order(open, always).into_iter().flatten())
        .skip_while(|i| *i != ix)
        .skip(1)
        .collect()
}

/// How high the strip is: beside the conversation it is part of the title bar.
pub(crate) fn strip_height(is_in_title_bar: bool) -> f32 {
    match is_in_title_bar {
        true => crate::workspace::HEADER_HEIGHT,
        false => 40.,
    }
}

/// One tab of a project's page: larger words, a little apart.
fn project_tab(id: SharedString, active: bool, p: &Palette) -> gpui_kit::Stateful<gpui_kit::Div> {
    h_flex()
        .id(id)
        .group("panel-tab")
        .flex_shrink(1.)
        .max_w(px(190.))
        .h(px(30.))
        .gap(px(6.))
        .items_center()
        .text_size(px(15.))
        .font_weight(FontWeight::SEMIBOLD)
        .cursor_pointer()
        .claims_press()
        .when(!active, |d| {
            d.text_color(p.muted_foreground)
                .hover(|d| d.text_color(p.foreground))
        })
}

/// One tab: words, and the red pen under those of the one shown.
fn tab_shape(id: SharedString, active: bool, p: &Palette) -> gpui_kit::Stateful<gpui_kit::Div> {
    h_flex()
        .id(id)
        .group("panel-tab")
        .flex_shrink(1.)
        .max_w(px(190.))
        .h(px(28.))
        .pl(px(10.))
        .pr(px(10.))
        .gap(px(6.))
        .items_center()
        .rounded(px(8.))
        .cursor_pointer()
        .claims_press()
        .map(|d| {
            if active {
                d.font_weight(FontWeight::SEMIBOLD)
            } else {
                d.text_color(p.muted_foreground)
                    .hover(|d| d.text_color(p.foreground))
            }
        })
}

/// The first unused reattach key: the thread's main one, then `#2`, `#3`…
fn next_terminal_key(base: &str, used: &[String]) -> String {
    if !used.iter().any(|k| k == base) {
        return base.to_owned();
    }
    let next = used
        .iter()
        .filter_map(|k| k.rsplit_once('#').and_then(|(_, n)| n.parse::<u32>().ok()))
        .max()
        .unwrap_or(1)
        + 1;
    format!("{base}#{next}")
}

fn focus_terminal(pane: &Entity<TerminalPane>, window: &mut Window, cx: &mut gpui_kit::App) {
    let view = pane.read(cx).view.clone();
    window.focus(&gpui_kit::Focusable::focus_handle(&view, cx), cx);
}

/// "github.com" for a URL, for untitled pages.
fn host(url: &str) -> Option<String> {
    let rest = url.split_once("://")?.1;
    let host = rest.split(['/', '?', '#']).next()?;
    (!host.is_empty()).then(|| host.trim_start_matches("www.").to_owned())
}

/// A shell's "user@host:~/dev/app" title as just "app".
fn terminal_title(title: &str) -> String {
    match title.split_once(':') {
        Some((who, path)) if who.contains('@') => {
            let path = path.trim().trim_end_matches('/');
            match path.rsplit('/').next() {
                Some(name) if !name.is_empty() => name.to_owned(),
                _ => path.to_owned(),
            }
        }
        _ => title.to_owned(),
    }
}

/// A tab's icon and label.
fn tab_face(tab: &Open, p: &Palette, cx: &gpui_kit::App) -> (AnyElement, String) {
    let icon = |name: IconName| Icon::new(name).xsmall().into_any_element();
    match tab {
        Open::Threads { .. } => (icon(IconName::MessagesSquare), "Threads".into()),
        Open::Artifact { view, .. } => {
            let view = view.read(cx);
            let kind = view.kind().map_or(IconName::Layers, artifacts::kind_icon);
            (icon(kind), view.title())
        }
        Open::Context(_) => (icon(IconName::BookOpen), "Context".into()),
        Open::Files => (icon(IconName::FolderTree), "Files".into()),
        Open::Changes => (icon(IconName::GitCompare), "Changes".into()),
        Open::Btw => (icon(IconName::Sparkles), "Side-chat".into()),
        Open::Terminal { pane, .. } => (
            icon(IconName::SquareTerminal),
            terminal_title(&pane.read(cx).label()),
        ),
        Open::Page { view } => {
            let v = view.read(cx);
            let title = v
                .title()
                .filter(|t| !t.trim().is_empty())
                .map(str::to_owned)
                .or_else(|| v.url().and_then(host))
                .unwrap_or_else(|| "New Tab".into());
            let face = if v.is_loading() {
                Spinner::new()
                    .xsmall()
                    .color(p.muted_foreground)
                    .into_any_element()
            } else {
                icon(IconName::Globe)
            };
            (face, title)
        }
        Open::Device { view } => {
            let v = view.read(cx);
            let face = if v.is_busy() {
                Spinner::new()
                    .xsmall()
                    .color(p.muted_foreground)
                    .into_any_element()
            } else {
                icon(IconName::Smartphone)
            };
            (face, v.title(cx))
        }
        Open::File { path, .. } => {
            let name = path.rsplit('/').next().unwrap_or(path).to_owned();
            (crate::file_icons::icon(&name, false, false, px(14.)), name)
        }
        Open::Agent { view, .. } => {
            let view = view.read(cx);
            let face = match view.harness(cx) {
                Some(h) => crate::brand::agent_logo(&h, px(13.), p),
                None => icon(IconName::Bot),
            };
            (face, view.title(cx))
        }
    }
}

impl Render for WorkbenchPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let Some((thread_id, thread)) = self.selected(cx) else {
            return v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .bg(p.background)
                .text_sm()
                .text_color(p.muted_foreground)
                .child("Select a thread to see its files, changes and tools.")
                .into_any_element();
        };
        if thread.read(cx).model.is_none() {
            return div().size_full().bg(p.background).into_any_element();
        }
        let tab_scroll = self.tab_scroll.clone();
        self.ensure(&thread_id, &thread, window, cx);
        // Nothing opened yet, or the last tab closed.
        let extras = crate::theme::extras(cx);
        let panel = &self.threads[&thread_id];
        if panel.tabs.is_empty()
            && let Some(first) = panel.always(extras).first()
        {
            self.add(&thread_id, first.clone(), window, cx);
        }
        let renaming: Vec<_> = self.threads[&thread_id]
            .tabs
            .iter()
            .map(|t| match t {
                Open::Device { view } => self.rename_field(&thread_id, view.entity_id()),
                _ => None,
            })
            .collect();
        let panel = &self.threads[&thread_id];
        let active = panel.active;
        let on_project = panel.project.is_some();

        let tabs = h_flex()
            .id("panel-tabs")
            .flex_shrink(1.)
            .min_w_0()
            .h_full()
            .items_center()
            .overflow_x_scroll()
            .when(on_project, |d| d.gap(px(18.)))
            .track_scroll(&tab_scroll);
        let strip = strip_order(&kinds(&panel.tabs), panel.always(extras));
        let place = strip.iter().position(|at| *at == Ok(active));
        let touch = window.last_input_was_touch();
        let faces: Vec<AnyElement> = strip
            .into_iter()
            .map(|at| match at {
                Ok(ix) => {
                    let field = renaming.get(ix).cloned().flatten();
                    self.tab(&thread_id, ix, field, touch, &p, cx)
                }
                Err(kind) => {
                    let id = thread_id.clone();
                    let label = match kind {
                        Tab::Threads => "Threads",
                        Tab::Context => "Context",
                        Tab::Changes => "Changes",
                        Tab::Files => "Files",
                        _ => "Browser",
                    };
                    let shape = if on_project { project_tab } else { tab_shape };
                    let tab = shape(SharedString::from(format!("panel-tab-{label}")), false, &p);
                    #[cfg(all(test, feature = "test-support"))]
                    let tab = tab.debug_selector(move || format!("tab {label}"));
                    tab.child(label)
                        .says(label)
                        .role(gpui_kit::Role::Tab)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.add(&id, kind.clone(), window, cx)
                        }))
                        .into_any_element()
                }
            })
            .collect();
        let tabs = tabs.children(faces);
        // A new or picked tab scrolls into view, and again once it and its room have their widths, which the frame before says.
        let place = place.unwrap_or(0);
        let width = self.tab_scroll.bounds_for_item(place).map(|b| b.size.width);
        let widths = (self.tab_scroll.bounds().size.width, width);
        let had = (self.shown.take()).filter(|(id, at, _)| (id, at) == (&thread_id, &active));
        // Afterwards the strip is the person's to scroll.
        let widths = match had {
            Some((_, _, had)) if had.is_none_or(|had| had == widths) => None,
            _ => {
                self.tab_scroll.scroll_to_item(place);
                window.request_animation_frame();
                Some(widths)
            }
        };
        self.shown = Some((thread_id.clone(), active, widths));
        let anchor = self.add_anchor.clone();
        let (add_id, menu_id) = (thread_id.clone(), thread_id.clone());
        let add = div().id("panel-tab-add");
        #[cfg(all(test, feature = "test-support"))]
        let add = add.debug_selector(|| "add to the panel".into());
        let add = div()
            .relative()
            .flex_none()
            .child(
                add.p(px(6.))
                    .rounded(px(8.))
                    .cursor_pointer()
                    .text_color(p.foreground)
                    .hover(|d| d.bg(p.hover))
                    .claims_press()
                    .says(match on_project {
                        true => "New thread",
                        false => "Add to the panel",
                    })
                    .child(Icon::new(IconName::Plus).size(px(16.)))
                    .when(on_project, |d| {
                        d.tooltip(crate::project::tip("New thread")).on_mouse_down(
                            gpui_kit::MouseButton::Right,
                            cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.add_menu(&menu_id, window, cx)
                            }),
                        )
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if !on_project {
                            this.add_menu(&add_id, window, cx);
                        } else if !this.close_new_thread(window, cx) {
                            this.open_new_thread(window, cx);
                        }
                    })),
            )
            .child(
                canvas(
                    move |bounds, _, _| anchor.set(Some(bounds)),
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            );
        let mut add = Some(add);
        let panel_ports: Vec<loft_protocol::ListeningPort> = self.thread_ports(&thread_id).to_vec();
        let mut port_pills = h_flex().gap_1().items_center().flex_none();
        for port in panel_ports.into_iter().take(3) {
            let url = port.url.clone();
            let tip = if port.process.is_empty() {
                format!("{} — Open in browser panel", port.url)
            } else {
                format!("{} ({}) — Open in browser panel", port.url, port.process)
            };
            port_pills = port_pills.child(
                h_flex()
                    .id(SharedString::from(format!("panel-port-{}", port.port)))
                    .gap_1()
                    .items_center()
                    .px_1p5()
                    .py(px(2.))
                    .rounded(px(5.))
                    .bg(p.success.opacity(0.14))
                    .text_color(p.success)
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .cursor_pointer()
                    .hover(|d| d.bg(p.success.opacity(0.24)))
                    .says(format!("Open port {}", port.port))
                    .child(div().size(px(6.)).rounded_full().bg(p.success))
                    .child(format!(":{}", port.port))
                    .tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                    })
                    .claims_press()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let url = url.clone();
                        this.store.update(cx, |_, cx| {
                            cx.emit(crate::store::StoreEvent::Browse { url })
                        });
                    })),
            );
        }
        let tool = |id: &'static str| {
            div()
                .id(id)
                .flex_none()
                .p(px(6.))
                .rounded(px(8.))
                .cursor_pointer()
                .text_color(p.foreground)
                .hover(|d| d.bg(p.hover))
                .claims_press()
        };
        let strip = h_flex()
            .id("panel-strip")
            .flex_shrink_0()
            .h(px(strip_height(self.corner.is_some())))
            .items_center()
            .map(|d| match on_project {
                true => d
                    .pl(px(20.))
                    .gap(px(6.))
                    .border_b_1()
                    .border_color(p.border),
                false => d.pl(px(10.)).gap(px(2.)),
            })
            .map(|d| match self.corner {
                Some(corner) => d
                    .pr(px(corner))
                    .on_click(crate::workspace::titlebar_double_click)
                    .moves_window(),
                None => d.pr_2(),
            })
            .child(tabs)
            .when(!on_project && extras, |d| d.children(add.take()))
            .child(div().flex_1())
            .child(port_pills)
            .when(on_project, |d| d.children(add.take()))
            // (There the keys and the + menu bring a terminal up.)
            .when(!on_project && extras || self.dock_open, |d| {
                d.child(
                    tool("panel-terminal")
                        .when(self.dock_open, |d| d.bg(p.selected))
                        .unfolds("Terminal", self.dock_open)
                        .child(Icon::new(IconName::SquareTerminal).size(px(16.)))
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(PanelEvent::ToggleDock))),
                )
            })
            // With no room beside the conversation there is nothing to
            // fill or go back to: the panel is all there is.
            .when(!self.cramped, |strip| {
                let label = match (on_project, self.maximized) {
                    (true, false) => "Fill the page",
                    (true, true) => "Put it back beside the chat",
                    (false, false) => "Fill the window",
                    (false, true) => "Back beside the conversation",
                };
                let fill = tool("panel-maximize").says(label);
                #[cfg(all(test, feature = "test-support"))]
                let fill = fill.debug_selector(|| "fill the page".into());
                strip.child(
                    fill.child(
                        Icon::new(if self.maximized {
                            IconName::Minimize2
                        } else {
                            IconName::Maximize2
                        })
                        .size(px(16.)),
                    )
                    .tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(label).build(window, cx)
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        let on = !this.maximized;
                        this.set_maximized(on, cx);
                    })),
                )
            });

        let panel = self.threads.get(&thread_id).expect("ensured");
        // Over whatever stands in the panel.
        let card = self.new_thread_card(cx);
        let card = card.filter(|card| card.read(cx).is_open()).map(|card| {
            let (margin, column) = (px(16.), px(crate::project::threads::COLUMN - 32.));
            let place = div()
                .absolute()
                .top(px(strip_height(self.corner.is_some()) + 4.))
                .left_0()
                .right_0()
                .px(margin)
                .flex()
                .justify_center()
                .child(div().w_full().max_w(column).child(card));
            gpui_kit::deferred(place).with_priority(1)
        });
        let hides_list = self.store.read(cx).thread_beside().is_some();
        let body: AnyElement = match panel.active_tab() {
            // Drawn again only when something in it changed.
            // (The thread that stands over it hides it.)
            Some(Open::Threads { .. }) if hides_list => div().into_any_element(),
            Some(Open::Threads { view, .. }) => crate::reader::kept(view.clone().into(), window),
            Some(Open::Context(view)) => crate::reader::kept(view.clone().into(), window),
            Some(Open::Artifact { view, .. }) => view.clone().into_any_element(),
            Some(Open::Files) => panel
                .files
                .clone()
                .map_or_else(|| div().into_any_element(), IntoElement::into_any_element),
            Some(Open::Changes) => panel
                .changes
                .clone()
                .map_or_else(|| div().into_any_element(), IntoElement::into_any_element),
            Some(Open::Btw) => panel
                .btw
                .clone()
                .map_or_else(|| div().into_any_element(), IntoElement::into_any_element),
            Some(Open::Terminal { pane, .. }) => pane.clone().into_any_element(),
            Some(Open::Page { view }) => view.clone().into_any_element(),
            Some(Open::Device { view }) => {
                view.update(cx, |v, _| v.set_floating(false));
                view.clone().into_any_element()
            }
            Some(Open::File { viewer, .. }) => viewer.clone().into_any_element(),
            Some(Open::Agent { view, .. }) => view.clone().into_any_element(),
            None => div().into_any_element(),
        };
        v_flex()
            .size_full()
            .bg(p.background)
            .relative()
            // ⌘W with the keys in here closes what they are in.
            .on_action(
                cx.listener(|this, _: &crate::workspace::CloseInnermost, _, cx| {
                    if !this.close_shown(cx) {
                        cx.propagate();
                    }
                }),
            )
            .child(strip)
            .child(div().flex_1().min_h_0().child(body))
            .children(card)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{host, next_terminal_key, terminal_title};

    #[test]
    fn what_stands_right_of_a_tab_goes_by_the_strip() {
        use super::{BESIDE_A_CHAT, Tab};
        let right_of = |open: &[Tab], ix| super::right_of(open, BESIDE_A_CHAT, ix);
        let open = [Tab::Terminal, Tab::Changes, Tab::Browser];
        assert_eq!(right_of(&open, 0), [0; 0]);
        assert_eq!(right_of(&open, 1), [2, 0]);
        assert_eq!(right_of(&open, 2), [0]);
        assert_eq!(right_of(&open, 9), [0; 0]);
    }

    #[test]
    fn changes_files_and_browser_are_always_there() {
        use super::{BESIDE_A_CHAT, BESIDE_A_PROJECT, Tab};
        let strip_order = |open: &[Tab]| super::strip_order(open, BESIDE_A_CHAT);
        let (changes, files, browser) = (Tab::Changes, Tab::Files, Tab::Browser);
        assert_eq!(
            strip_order(&[]),
            [
                Err(changes.clone()),
                Err(files.clone()),
                Err(browser.clone())
            ]
        );
        // Pages take the Browser's place, all of them; the rest follows as opened.
        let open = [
            Tab::Terminal,
            browser.clone(),
            files.clone(),
            browser,
            Tab::Btw,
        ];
        let shown = [Err(changes), Ok(2), Ok(1), Ok(3), Ok(0), Ok(4)];
        assert_eq!(strip_order(&open), shown);
        // On a project's page only its threads are; the others when they are opened.
        let on_a_project = |open: &[Tab]| super::strip_order(open, BESIDE_A_PROJECT);
        let context = Err(Tab::Context);
        assert_eq!(on_a_project(&[]), [Err(Tab::Threads), context.clone()]);
        assert_eq!(
            on_a_project(&[Tab::Changes, Tab::Threads]),
            [Ok(1), context, Ok(0)]
        );
    }

    #[test]
    fn terminal_keys_fill_in_order() {
        let keys = |v: &[&str]| v.iter().map(|k| k.to_string()).collect::<Vec<_>>();
        assert_eq!(next_terminal_key("t", &[]), "t");
        assert_eq!(next_terminal_key("t", &keys(&["t"])), "t#2");
        assert_eq!(next_terminal_key("t", &keys(&["t", "t#2", "t#5"])), "t#6");
        // The main shell moved away (or closed): it is free again.
        assert_eq!(next_terminal_key("t", &keys(&["t#2"])), "t");
    }

    #[test]
    fn terminal_tabs_show_the_folder() {
        assert_eq!(terminal_title("me@box:~/dev/app"), "app");
        assert_eq!(terminal_title("me@box:~"), "~");
        assert_eq!(terminal_title("vim notes.md"), "vim notes.md");
    }

    #[test]
    fn hosts_for_untitled_tabs() {
        assert_eq!(
            host("https://www.youtube.com/watch?v=1").as_deref(),
            Some("youtube.com")
        );
        assert_eq!(
            host("http://localhost:3000/").as_deref(),
            Some("localhost:3000")
        );
        assert_eq!(host("about:blank"), None);
    }
}
