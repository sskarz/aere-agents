// Changed for Aere Agents.
//! The main window: an integrated sidebar (search, projects → threads,
//! status), a breadcrumb header, the conversation timeline and a floating
//! composer.

use crate::ask::change::ChangeCard;
use crate::buttons::{self, Fits as _};
use crate::chat_zoom::Step;
use crate::ink;
use crate::its_window::ItsWindow as _;
use crate::model_picker::Menu;
use crate::panel::{Tab, WorkbenchPanel};
use crate::press::ClaimsPress as _;
use crate::reader::Says as _;
use crate::spinner::Spinner;
use crate::store::deleting::asks_before;
use crate::store::{AppStore, ConnState, StoreEvent, ThreadState};
use crate::theme::{self, Palette};
use crate::title_bar::{self, MovesWindow as _};
use crate::window_buttons;
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState, TextareaState};
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::resizable::{h_resizable, resizable_panel, v_resizable};
use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode};
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, ElementId, Entity, FontWeight,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, actions, div,
    prelude::FluentBuilder as _, px,
};
use loft_protocol::{HarnessId, ProjectId, ThreadId, ThreadStatus, ThreadWorkspace};
use std::collections::HashMap;

actions!(
    agentloft,
    [
        NewThread,
        NewChat,
        Interrupt,
        ToggleSidebar,
        ToggleTheme,
        OpenSettings,
        /// A new project, by its name. (`AddProject`: from a repository or a folder.)
        NewProject,
        AddProject,
        FocusSearch,
        About,
        ReportABug,
        ShowTips,
        LearnAere,
        Quit,
        TogglePanel,
        ApproveOnce,
        ApproveSession,
        DenyRequest,
        ShowFiles,
        ShowChanges,
        ShowTerminal,
        ToggleTerminal,
        ShowBrowser,
        ShowDevice,
        NewWindow,
        NewTab,
        OpenPalette,
        OpenInbox,
        OpenBoard,
        OpenBtw,
        OpenContextInspector,
        OpenIssues,
        OpenPromptLibrary,
        SteerMessage,
        ConnectToComputer,
        /// Find text in the conversation (`workspace/find.rs`).
        FindInThread,
        /// Close the innermost thing, open it again, go back (`workspace/leaving.rs`).
        CloseInnermost,
        ReopenChat,
        Back,
        CloseWindow,
        ToggleFullScreen,
        /// What every Mac app has in its menus, for whichever window is in front.
        Hide,
        HideOthers,
        ShowAll,
        Minimize,
        Zoom,
        ToggleProjectPanel,
        SearchProject,
        /// The arrow keys go through the sidebar's rows (`workspace/sidebar_keys.rs`).
        GoToSidebar,
        /// How big the chats are drawn (`chat_zoom.rs`).
        ChatActualSize,
        ChatZoomIn,
        ChatZoomOut,
        /// Whoever waits for you, else a new chat (Cue in the sidebar).
        AskAgent
    ]
);

mod add_menu;
mod box_parts;
pub(crate) mod bring_in;
mod chat_parts;
// The composer's recall, thread context and quoting (`workspace/compose.rs`).
mod compose;
mod cue_button;
pub(crate) mod deleting;
mod device_card;
mod dictation;
mod find;
pub(crate) mod frame;
mod handoff;
mod header;
mod leaving;
mod library;
pub(crate) mod machines;
pub(crate) mod message_box;
mod new_chat;
pub(crate) mod projects;
pub(crate) use header::text_width;
pub(crate) use projects::SHOW_IN;
pub(crate) use projects::folders_of;
mod project_hero;
mod side_lists;
mod side_menus;
pub(crate) use side_menus::copy_id;
pub(crate) use side_menus::project_menu;
mod side_rows;
pub(crate) use side_rows::spaced;
pub(crate) mod sidebar;
mod sidebar_keys;
mod sides;
mod slash;
pub(crate) mod thread_safety;
mod works_on;
pub use compose::QuoteSelection;
pub use dictation::Dictate;
use message_box::Way;
pub(crate) use message_box::is_the_persons;

const CONTEXT: &str = "Workspace";
pub(crate) const SIDEBAR_WIDTH: f32 = 252.;
pub(crate) const HEADER_HEIGHT: f32 = 56.;
/// Leaves room for the macOS traffic lights in the transparent title bar
/// (a browser tab has none, and Windows' buttons are on the right, so only
/// the usual margin there).
const TRAFFIC_LIGHTS_INSET: f32 = if window_buttons::DRAWN { 83. } else { 16. };

pub fn bind_keys(cx: &mut gpui_kit::App) {
    cx.bind_keys(message_box::key_bindings());
    // Every shortcut, with the user's own keys (Settings → Shortcuts).
    crate::keymap::apply(cx);
    cx.bind_keys(crate::browser_paste::key_bindings());
    cx.bind_keys(crate::project::threads::key_bindings());
    cx.bind_keys(sidebar_keys::key_bindings());
    cx.bind_keys(crate::panel::viewer::key_bindings());
    cx.bind_keys(crate::settings::project_card::key_bindings());
    // (Not in the middle of the key: the window in front couldn't be asked.)
    cx.on_action(|_: &Quit, cx| {
        cx.defer(|cx| {
            if crate::settings::project_card::may_all_go(cx) && crate::settings::may_quit(cx) {
                crate::windows::quit(cx);
            }
        });
    });
    // Whatever has the keyboard, and from every window.
    cx.on_action(|_: &OpenSettings, cx| {
        cx.defer(|cx| {
            if let Some(store) = crate::windows::local_store(cx) {
                crate::settings::open(store, None, cx);
            }
        });
    });
    cx.on_action(|_: &ToggleFullScreen, cx| in_front(cx, |window| window.toggle_fullscreen()));
    cx.on_action(|_: &Minimize, cx| in_front(cx, |window| window.minimize_window()));
    cx.on_action(|_: &Zoom, cx| in_front(cx, |window| window.zoom_window()));
    if crate::host::is_mac() && !crate::host::IS_WEB {
        cx.on_action(|_: &Hide, cx| cx.hide());
        cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
        cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    }
}

/// They mean the same in every Mac app, so they aren't among the shortcuts a person changes.
pub(crate) fn system_keys() -> [(&'static str, Box<dyn gpui_kit::Action>); 3] {
    [
        ("cmd-h", Box::new(Hide)),
        ("alt-cmd-h", Box::new(HideOthers)),
        ("cmd-m", Box::new(Minimize)),
    ]
}

/// The window in front does it. (The one that was typed in is being updated now.)
fn in_front(cx: &mut gpui_kit::App, does: fn(&mut Window)) {
    cx.defer(move |cx| {
        if let Some(window) = cx.active_window() {
            let _ = window.update(cx, |_, window, _| does(window));
        }
    });
}

/// The native menu bar. What only Aere Agents has is in it with "Show all tools" on (`theme::extras`).
/// Set by `keymap::apply`, whenever that or the shortcuts change.
pub(crate) fn app_menus(extras: bool) -> Vec<gpui_kit::Menu> {
    use gpui_kit::component::input::{Copy, Cut, Paste, Redo, SelectAll, Undo};
    use gpui_kit::{Menu, MenuItem, OsAction, SystemMenuType};
    let mut file = vec![MenuItem::action("New Chat", NewChat)];
    if extras {
        file.push(MenuItem::action("New Thread", NewThread));
        file.push(MenuItem::action("New Pane", NewTab));
    }
    file.push(MenuItem::action("New Window", NewWindow));
    if extras {
        let name = "Connect to Another Computer…";
        file.push(MenuItem::action(name, ConnectToComputer));
    }
    file.extend([
        MenuItem::separator(),
        MenuItem::action("New Project…", NewProject),
        MenuItem::separator(),
        MenuItem::action("Close", CloseInnermost),
        MenuItem::action("Reopen Closed Chat", ReopenChat),
        MenuItem::action("Close Window", CloseWindow),
    ]);
    let mut view = vec![
        MenuItem::action("Toggle Sidebar", ToggleSidebar),
        MenuItem::action("Go to Sidebar", GoToSidebar),
        MenuItem::action("Toggle Panel", TogglePanel),
        MenuItem::separator(),
        MenuItem::action("Actual Size", ChatActualSize),
        MenuItem::action("Zoom In", ChatZoomIn),
        MenuItem::action("Zoom Out", ChatZoomOut),
        MenuItem::separator(),
        MenuItem::action("Project Panel", ToggleProjectPanel),
        MenuItem::action("Search Threads", SearchProject),
        MenuItem::separator(),
    ];
    if extras {
        view.extend([
            MenuItem::action("Files", ShowFiles),
            MenuItem::action("Changes", ShowChanges),
            MenuItem::action("Terminal", ToggleTerminal),
            MenuItem::action("Terminal in Side Panel", ShowTerminal),
            MenuItem::action("Browser", ShowBrowser),
            MenuItem::action("Device", ShowDevice),
            MenuItem::separator(),
        ]);
    }
    view.extend([
        MenuItem::action("Command Bar…", OpenPalette),
        MenuItem::action("Search Chats", FocusSearch),
        MenuItem::separator(),
    ]);
    if extras {
        view.push(MenuItem::action("Toggle Light/Dark", ToggleTheme));
        view.push(MenuItem::separator());
    }
    view.push(MenuItem::action("Full Screen", ToggleFullScreen));
    vec![
        Menu::new("Aere Agents").items([
            MenuItem::action("About Aere Agents", About),
            MenuItem::separator(),
            MenuItem::action("Settings…", OpenSettings),
            MenuItem::separator(),
            MenuItem::os_submenu("Services", SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action("Hide Aere Agents", Hide),
            MenuItem::action("Hide Others", HideOthers),
            MenuItem::action("Show All", ShowAll),
            MenuItem::separator(),
            MenuItem::action("Quit Aere Agents", Quit),
        ]),
        Menu::new("File").items(file),
        Menu::new("Edit").items([
            MenuItem::os_action("Undo", Undo, OsAction::Undo),
            MenuItem::os_action("Redo", Redo, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action("Cut", Cut, OsAction::Cut),
            MenuItem::os_action("Copy", Copy, OsAction::Copy),
            MenuItem::os_action("Paste", Paste, OsAction::Paste),
            MenuItem::os_action("Select All", SelectAll, OsAction::SelectAll),
            MenuItem::separator(),
            MenuItem::action("Find…", FindInThread),
        ]),
        Menu::new("View").items(view),
        Menu::new("Agent").items([MenuItem::action("Stop", Interrupt)]),
        // (By this name the system knows it, and lists the windows in it.)
        Menu::new("Window").items([
            MenuItem::action("Minimize", Minimize),
            MenuItem::action("Zoom", Zoom),
        ]),
        Menu::new("Help").items([
            MenuItem::action("Learn Aere", LearnAere),
            MenuItem::action("Tips", ShowTips),
            MenuItem::separator(),
            MenuItem::action("Report a Bug…", ReportABug),
        ]),
    ]
}

/// What can be renamed in its row in the sidebar.
#[derive(Clone, Debug, PartialEq)]
enum Named {
    Chat(ThreadId),
    Project(ProjectId),
}

pub struct WorkspaceView {
    pub(crate) store: Entity<AppStore>,
    /// Holds the keyboard when nothing in the window does (a click in the
    /// conversation lets go of the composer), so the window's own
    /// shortcuts (Ctrl+`, ⌘B, …) still reach it.
    focus: gpui_kit::FocusHandle,
    /// The Automations page, made the first time it is opened.
    automations_page: Option<Entity<crate::automations::AutomationsPage>>,
    /// The Needs-Attention Inbox page, made the first time it is opened.
    inbox_page: Option<Entity<crate::inbox::InboxPage>>,
    /// The Kanban Board page, made the first time it is opened.
    board_page: Option<Entity<crate::board::BoardPage>>,
    library_page: Option<Entity<crate::project::library::Library>>,
    composers: HashMap<ThreadId, Entity<TextareaState>>,
    /// Per-thread composer event subscriptions (dropped when the composer is pruned).
    composer_subs: HashMap<ThreadId, Subscription>,
    /// The find bar, while open (`workspace/find.rs`).
    finding: Option<find::Find>,
    /// Dictation into a composer, while it records or is transcribed.
    dictation: Option<dictation::Dictation>,
    /// The chats that moved to another folder, and what they are now.
    went: HashMap<ThreadId, ThreadId>,
    /// The dictation key (a lone modifier) is down: since when, and
    /// whether another key went down with it (a combination, not a press).
    side_press: Option<(web_time::Instant, bool)>,
    /// Watches the dictation key.
    _side_keys: gpui_kit::Task<()>,
    /// Threads whose composer has something typed in it right now (a
    /// draft is saved a moment later).
    typed: std::collections::HashSet<ThreadId>,
    /// Images waiting in each thread's composer.
    attachments: HashMap<ThreadId, Vec<crate::attachments::PendingImage>>,
    /// Large pastes held as chips until sent, per thread.
    pasted: HashMap<ThreadId, Vec<String>>,
    /// Notes left on the browser page, waiting to be sent.
    page_notes: HashMap<ThreadId, Vec<loft_protocol::PageNote>>,
    /// Notes left on documents open in a thread's panel, not sent yet: the
    /// file (as its tab has it) and the note.
    doc_notes: HashMap<ThreadId, Vec<(String, crate::panel::docs::DocNote)>>,
    /// Review comments left on lines in the Changes diff view, not sent yet.
    diff_notes: HashMap<ThreadId, Vec<crate::panel::changes::DiffNote>>,
    /// Draft reply target docked above each thread's composer (`a6` Option A).
    replying_to: HashMap<ThreadId, crate::reply::ReplyRef>,
    /// What each composer shows while empty: the agent's suggested next
    /// message, or the agent's invitation.
    composer_placeholder: HashMap<ThreadId, String>,
    observed: HashMap<ThreadId, Subscription>,
    /// Sidebar search field and its subscription, created lazily when search opens.
    search: Option<(Entity<InputState>, Subscription)>,
    query: String,
    /// The search field shows at the top of the sidebar.
    search_open: bool,
    /// The window is too narrow for the sidebar beside the conversation,
    /// and whether the sidebar was open before.
    tucked: Option<bool>,
    /// A chat was asked for because none was open.
    welcomed: bool,
    /// Until the first chat is there.
    first_start: Option<Entity<crate::first_start::FirstStart>>,
    /// To be run in the terminal of this chat once it is open; without one, of
    /// the new chat that is being made for it.
    pub(crate) runs_when_open: Option<(Option<ThreadId>, String)>,
    /// The empty chat whose box got the keys when it came up.
    ready_to_type: Option<ThreadId>,
    side_scroll: gpui_kit::ScrollHandle,
    /// How far down the sidebar's list its chats begin, as last laid out.
    chats_at: std::rc::Rc<std::cell::Cell<Option<f32>>>,
    /// The chat whose row the sidebar scrolls to.
    reveals: Option<ThreadId>,
    /// Sidebar threads picked together (shift-click), in sidebar order.
    multi: Vec<ThreadId>,
    /// A press on a row picks it, or lets it go again (asked for in the command bar).
    is_picking: bool,
    /// The chat that was open when that began.
    picked_beside: Option<ThreadId>,
    /// Where a shift-click range starts: the last thread clicked.
    anchor: Option<ThreadId>,
    /// What is being renamed in its row in the sidebar, and its field.
    renaming: Option<(Named, Entity<InputState>, Subscription)>,
    /// When ⌘W was pressed last (`workspace/leaving.rs`).
    closed_at: Option<web_time::Instant>,
    /// Threads whose messages match the sidebar search, and the search
    /// those answer.
    search_hits: HashMap<ThreadId, loft_protocol::SearchHit>,
    search_seq: u64,
    /// The open `/` or `@` completion popover.
    completion: Option<crate::completion::Completion>,
    completion_seq: u64,
    message_box: message_box::MessageBox,
    /// Sent prompts being recalled with ↑ (`workspace/compose.rs`).
    composing: compose::Composing,
    /// Open the folder browser on the next render (asked for without a
    /// window at hand).
    pending_add_project: bool,
    projects: projects::Projects,
    /// The floating mini browser, shown when an agent drives the browser
    /// while the panel isn't showing it.
    browser_preview: bool,
    /// The tab the mini browser shows (the one an agent used last).
    browser_preview_page: Option<loft_protocol::PageId>,
    /// Tabs handed to the person that were brought up already, and the
    /// handoff whose tabs were last asked for (`workspace/handoff.rs`).
    handoffs: handoff::Seen,
    /// Where the mini browser was dragged to, as its distance from the
    /// conversation's right and bottom edges (`None`: its usual corner).
    browser_preview_at: Option<gpui_kit::Point<gpui_kit::Pixels>>,
    /// The thread's device floats over the conversation (an agent used it
    /// while the panel showed something else, or the person floated it).
    device_preview: bool,
    /// Where the floating device was dragged to (as `browser_preview_at`).
    device_preview_at: Option<gpui_kit::Point<gpui_kit::Pixels>>,
    /// How wide its screen area was made (`None`: as wide as at first).
    device_preview_w: Option<f32>,
    /// The conversation's size as last laid out (the mini browser stays in it).
    preview_room: std::rc::Rc<std::cell::Cell<gpui_kit::Size<gpui_kit::Pixels>>>,
    /// Whether we listen to the browser's events yet (annotations).
    /// Each shown thread's model picker (panes side by side each have
    /// one), and which list of the focused pane's is open.
    model_pickers: HashMap<
        ThreadId,
        (
            Entity<crate::model_picker::ModelPicker>,
            gpui_kit::Subscription,
        ),
    >,
    picker_open: Option<(ThreadId, Menu)>,
    header: header::Header,
    new_chat: new_chat::NewChat,
    /// Usage popover card, created lazily on first open.
    pub(crate) usage_card: Option<Entity<crate::usage_card::UsageCard>>,
    pub(crate) earlier_chats: Entity<crate::earlier_chats::EarlierChats>,
    /// The chat whose usage card is open.
    usage_open: Option<ThreadId>,
    /// Where the message box is, and its row of buttons.
    box_seen: std::rc::Rc<std::cell::Cell<[gpui_kit::Bounds<gpui_kit::Pixels>; 2]>>,
    /// Pending debounced draft saves, per thread.
    draft_saves: HashMap<ThreadId, gpui_kit::Task<()>>,
    /// What a box took over from another window, until it says that it changed.
    drafts_followed: HashMap<ThreadId, String>,
    /// The forms for open questions and plans (kept while open, so what
    /// was picked or typed survives switching threads).
    ask_forms: HashMap<loft_protocol::RequestId, Entity<crate::ask::AskForm>>,
    /// What agents want to change about their projects: their cards, by request.
    change_cards: HashMap<loft_protocol::RequestId, (ThreadId, Entity<ChangeCard>)>,
    /// Threads whose saved draft has been put back in their composer.
    drafts_restored: std::collections::HashSet<ThreadId>,
    /// The new-worktree branch chooser and whether it's open.
    branch_picker: Option<Entity<crate::branch_picker::BranchPicker>>,
    branch_picker_open: bool,
    /// The chat whose list of branches was asked for from the command bar, until it is there.
    branch_asked: Option<ThreadId>,
    pub(crate) sidebar_open: bool,
    /// What was shown last frame (thread, Automations, Inbox, Board): on a phone,
    /// picking something else closes the sidebar that covers it.
    shown: Option<(Option<ThreadId>, Option<machines::Place>, [bool; 4])>,
    /// The sidebar's width this frame (the whole screen on a phone).
    sidebar_width: f32,
    pub panel: Entity<WorkbenchPanel>,
    /// Whether the side panel is out, and how wide: beside a chat, and
    /// beside a project's page, each as it was left (`workspace/sides.rs`).
    pub(crate) sides: sides::Sides,
    /// The question before something is deleted, and the line with Undo (created lazily).
    deleting: Option<Entity<deleting::DeletingView>>,
    /// The card when another machine wants to connect (created lazily).
    asks_to_connect: Option<Entity<crate::settings::AllowView>>,
    /// Where the page and its message boxes are, for that line.
    place: std::rc::Rc<deleting::Place>,
    /// When an agent last used each device for a thread (`DeviceDriven`):
    /// the Device panel opens for the first use in a while, not again
    /// every second after the person closed it.
    device_driven: HashMap<(ThreadId, loft_protocol::DeviceId), web_time::Instant>,
    /// Terminals docked under the conversation (Ctrl+`), created lazily when opened.
    dock: Option<Entity<crate::panel::dock::TerminalDock>>,
    pub(crate) dock_open: bool,
    dock_slide: Slide,
    /// The dock's height as last laid out (it slides, and reopens, at it).
    dock_height: std::rc::Rc<std::cell::Cell<f32>>,
    /// The thread's project actions in the header (`actions.rs`).
    pub(crate) actions_bar: crate::actions::ActionsBar,
    /// Where the details button is (its card opens under it).
    details_anchor: std::rc::Rc<std::cell::Cell<Option<gpui_kit::Bounds<gpui_kit::Pixels>>>>,
    /// What a screen reader says by itself.
    news: crate::reader::News,
    sidebar_slide: Slide,
    /// How far open the sidebar is drawn this frame (0–1).
    sidebar_amount: f32,
    panel_slide: Slide,
    details_slide: Slide,
    /// How far open the details card is drawn this frame (0–1).
    details_amount: f32,
    /// The card floats over the conversation's right margin (one pane):
    /// how much of the margin it takes, which the conversation keeps clear.
    /// Zero when it docks as a column beside the panes instead.
    details_inset: f32,
    /// Cue, in the chat that has the focus.
    pub(crate) cue: Entity<crate::cue::CueView>,
    /// The person's other machines.
    there: machines::InWindow,
    /// The keyboard among the sidebar's rows.
    side_keys: sidebar_keys::SidebarKeys,
    /// It was drawn before, so the window knows what is in it.
    was_drawn: bool,
    /// The chats were made larger or smaller just now: "110 %" stands over them until this is over.
    pub(crate) zoom_shown: Option<gpui_kit::Task<()>>,
    /// Cue at the foot of the sidebar.
    cue_button: Entity<cue_button::CueButton>,
    /// The card floats over the conversation (one pane) rather than
    /// docking as a column. Apart from the inset, which may be zero while
    /// it floats: the card's own width must not change the room measured.
    details_float: bool,
    /// The conversation's width as last laid out (the turn map needs a margin).
    /// Each pane's conversation width (the turn map needs a margin).
    timeline_widths: HashMap<ThreadId, std::rc::Rc<std::cell::Cell<f32>>>,
    /// The width of the chat drawn last.
    last_column: f32,
    /// The pane area's size, measured: how many panes fit.
    pane_room: std::rc::Rc<std::cell::Cell<(f32, f32)>>,
    /// While drawing a pane: whether it is the focused one (popovers and
    /// the mini browser show only there).
    pub(crate) rendering_focused: bool,
    /// The chat being drawn is the one in the panel beside a project's page.
    rendering_beside: bool,
    /// That one's bar, and the header of a project's page.
    pub(crate) beside: crate::project::thread_panel::ThreadPanel,
    pub(crate) page: crate::project::header::Header,
    /// The turn-map tick being hovered (its peek card shows).
    peek: Option<(ThreadId, usize)>,
    /// The details card is docked open (shown while the window is wide).
    details_open: bool,
    details_card: Option<Entity<crate::details::DetailsCard>>,
    /// Width of the conversation area (with the dock), to decide docking.
    details_room: std::rc::Rc<std::cell::Cell<f32>>,
    /// Dev/test hook: `AERE_AGENTS_DEV_TAB=files|changes|agent|file:<path>|docnote:<spec>`
    /// opens a panel tab once the first thread has loaded.
    dev_tab: Option<String>,
    /// Last window title set (the native tab label).
    window_title: String,
    _subs: Vec<Subscription>,
}

/// The most ticks beside a chat, one for each message of yours: about as many as fit.
const TICKS: usize = 90;

/// Which of so many ticks are drawn: those around the one that is lit.
fn ticks_shown(count: usize, lit: usize) -> std::ops::Range<usize> {
    let first = lit
        .saturating_sub(TICKS / 2)
        .min(count.saturating_sub(TICKS));
    first..count.min(first + TICKS)
}

impl WorkspaceView {
    pub fn new(store: Entity<AppStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let panel = cx.new(|cx| WorkbenchPanel::new(store.clone(), window, cx));
        let subs = vec![
            cx.subscribe_in(&store, window, |this, _, event, window, cx| {
                this.on_store_event(event, window, cx)
            }),
            // Notes and screenshots from a thread's browser go to its composer.
            cx.subscribe_in(&panel, window, |this, _, event, window, cx| match event {
                crate::panel::PanelEvent::Annotation(thread_id, note) => {
                    this.add_annotation(thread_id, note, window, cx)
                }
                crate::panel::PanelEvent::DocNote(thread_id, path, note) => {
                    this.add_doc_note(thread_id, path, note, cx)
                }
                crate::panel::PanelEvent::AddToMessage(thread_id, text) => {
                    this.add_terminal_selection(thread_id, text, window, cx)
                }
                crate::panel::PanelEvent::Maximized(is_whole) => {
                    this.panel_was_maximized(*is_whole, window, cx)
                }
                crate::panel::PanelEvent::RenameThread(id) => {
                    this.rename_beside(id.clone(), window, cx)
                }
                crate::panel::PanelEvent::ShowPanel => {
                    this.open_panel();
                    cx.notify();
                }
                crate::panel::PanelEvent::ShowDock => {
                    this.dock_open = true;
                    cx.notify();
                }
                crate::panel::PanelEvent::HideDock => this.hide_dock(window, cx),
                crate::panel::PanelEvent::LeaveThread => this.leave_beside(window, cx),
                crate::panel::PanelEvent::ToChat => this.focus_chat(window, cx),
                crate::panel::PanelEvent::CloseShown => {
                    this.panel.update(cx, |panel, cx| panel.close_shown(cx));
                    this.focus_chat(window, cx);
                }
                crate::panel::PanelEvent::ToggleDock => {
                    if this.dock_open {
                        this.hide_dock(window, cx);
                    } else {
                        this.toggle_terminal(window, cx);
                    }
                }
                // Done annotating with no notes waiting: clear the page.
                crate::panel::PanelEvent::AnnotatingStopped(thread_id) => {
                    if this.page_notes.get(thread_id).is_none_or(|n| n.is_empty())
                        && let Some(browser) = this.panel.read(cx).existing_browser(thread_id, cx)
                    {
                        browser.update(cx, |b, cx| b.clear_annotations(cx));
                    }
                }
                crate::panel::PanelEvent::FloatDevice(thread_id) => {
                    this.float_device(thread_id, None, window, cx)
                }
                crate::panel::PanelEvent::Screenshot(thread_id, png) => {
                    if let Some(image) =
                        crate::attachments::PendingImage::png("screenshot.png", png.clone())
                    {
                        this.add_images(thread_id, vec![image], cx);
                    }
                }
                crate::panel::PanelEvent::DiffNote(thread_id, note) => {
                    this.diff_notes
                        .entry(thread_id.clone())
                        .or_default()
                        .push(note.clone());
                    cx.notify();
                }
                crate::panel::PanelEvent::DiffNoteRemoved(thread_id, note_id) => {
                    if let Some(list) = this.diff_notes.get_mut(thread_id) {
                        list.retain(|n| n.id != *note_id);
                    }
                    cx.notify();
                }
                crate::panel::PanelEvent::SendDiffNotes(thread_id) => {
                    if let Some(thread) = this.store.read(cx).threads.get(thread_id).cloned() {
                        let composer = this.composer_for(&thread, window, cx);
                        this.submit(thread_id, &composer, window, cx, Way::Return);
                    }
                }
                crate::panel::PanelEvent::ReviewChanges(thread_id, scope_label, files) => {
                    this.send_diff_review(thread_id, scope_label, files, cx);
                }
                crate::panel::PanelEvent::SendPrompt(thread_id, prompt) => {
                    let tid = thread_id.clone();
                    let text = prompt.clone();
                    this.store
                        .update(cx, |s, cx| s.send_message(tid, text, Vec::new(), cx));
                }
            }),
            cx.observe(&store, |_, store, cx| {
                // A page stood over it, and is gone.
                if !store.read(cx).unread_in_sight().is_empty() {
                    store.update(cx, |s, cx| s.see_shown(cx));
                }
                cx.notify();
            }),
            // The window title is the native tab label; hidden tabs don't
            // render, so keep it current from store changes.
            cx.observe_in(&store, window, |this, store, window, cx| {
                // (What is deleted isn't picked any more.)
                let there = &store.read(cx).workspace;
                let had_picked = !this.multi.is_empty();
                this.multi.retain(|id| there.thread(id).is_some());
                // Nor is anything picked beside another chat than the one it began beside.
                if had_picked && this.multi.is_empty()
                    || this.is_picking && this.picked_beside != store.read(cx).selected
                {
                    this.ends_picking();
                }
                if !this.sides.is_pressed {
                    this.sync_sides(cx);
                }
                this.prune_gone_threads(cx);
                if this.deleting.is_none() && !store.read(cx).gone().is_empty() {
                    this.ensure_deleting(window, cx);
                }
                this.update_window_title(window, cx);
                this.look_for_handoff(window, cx);
            }),
            // Another window folded a machine's rows.
            cx.observe_global::<machines::Folded>(|_, cx| cx.notify()),
            // Follow the system light/dark switch when theme = "system".
            cx.observe_window_appearance(window, |_, _, cx| theme::apply(cx)),
            // Switching native tabs: refresh the tab strip. Back from
            // another app: the project's actions or config.toml may have been edited.
            cx.observe_window_activation(window, |this, window, cx| {
                this.actions_bar.stale();
                this.press_is_over(cx);
                if window.is_window_active() {
                    this.store
                        .update(cx, |store, cx| store.reload_settings_if_changed(cx));
                }
                cx.notify()
            }),
            cx.on_focus_lost(window, |this, window, cx| {
                if !this.chat_takes_keys(window, cx) {
                    this.focus.focus(window, cx);
                }
            }),
            cx.observe_keystrokes(|this, _, _, cx| {
                let now = cx.background_executor().now();
                let just_came = this.store.read(cx).requests_just_came.clone();
                just_came.borrow_mut().typed(now);
            }),
        ];
        let cue_button = {
            let (store, view) = (store.clone(), cx.weak_entity());
            cx.new(|cx| cue_button::CueButton::new(store, view, window, cx))
        };
        let place = std::rc::Rc::<deleting::Place>::default();
        // The app's keys work from the start, before anything is clicked.
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let earlier_chats = {
            let store = store.clone();
            cx.new(|cx| crate::earlier_chats::EarlierChats::new(store, window, cx))
        };
        // (Whether it is open, and has a menu open, is said to the popover.)
        cx.observe(&earlier_chats, |_, _, cx| cx.notify()).detach();
        Self {
            focus,
            store,
            automations_page: None,
            inbox_page: None,
            board_page: None,
            library_page: None,
            composers: HashMap::new(),
            composer_subs: HashMap::new(),
            finding: None,
            dictation: None,
            went: HashMap::new(),
            side_press: None,
            _side_keys: dictation::watch_side_keys(window, cx),
            typed: Default::default(),
            attachments: HashMap::new(),
            pasted: HashMap::new(),
            page_notes: HashMap::new(),
            doc_notes: HashMap::new(),
            diff_notes: HashMap::new(),
            replying_to: HashMap::new(),
            composer_placeholder: HashMap::new(),
            observed: HashMap::new(),
            search: None,
            query: String::new(),
            search_open: false,
            welcomed: false,
            first_start: None,
            there: Default::default(),
            side_keys: sidebar_keys::SidebarKeys::new(cx),
            was_drawn: false,
            zoom_shown: None,
            runs_when_open: None,
            ready_to_type: None,
            tucked: None,
            side_scroll: Default::default(),
            chats_at: Default::default(),
            reveals: None,
            multi: Vec::new(),
            is_picking: false,
            picked_beside: None,
            anchor: None,
            renaming: None,
            closed_at: None,
            search_hits: HashMap::new(),
            search_seq: 0,
            completion: None,
            completion_seq: 0,
            message_box: Default::default(),
            composing: Default::default(),
            pending_add_project: false,
            projects: Default::default(),
            browser_preview: false,
            browser_preview_page: None,
            handoffs: Default::default(),
            browser_preview_at: None,
            device_preview: false,
            device_preview_at: None,
            device_preview_w: None,
            preview_room: Default::default(),
            model_pickers: HashMap::new(),
            picker_open: None,
            header: Default::default(),
            new_chat: Default::default(),
            usage_card: None,
            earlier_chats,
            usage_open: None,
            box_seen: Default::default(),
            branch_picker: None,
            branch_picker_open: false,
            branch_asked: None,
            draft_saves: HashMap::new(),
            drafts_followed: HashMap::new(),
            ask_forms: HashMap::new(),
            change_cards: HashMap::new(),
            drafts_restored: Default::default(),
            sidebar_open: true,
            shown: None,
            sidebar_width: SIDEBAR_WIDTH,
            panel,
            sides: Default::default(),
            deleting: None,
            asks_to_connect: None,
            place,
            device_driven: HashMap::new(),
            dock: None,
            dock_open: false,
            dock_slide: Slide::default(),
            dock_height: std::rc::Rc::new(std::cell::Cell::new(DOCK_HEIGHT)),
            actions_bar: Default::default(),
            details_anchor: Default::default(),
            news: Default::default(),
            details_open: false,
            peek: None,
            timeline_widths: Default::default(),
            last_column: 0.,
            pane_room: Default::default(),
            rendering_focused: true,
            rendering_beside: false,
            beside: Default::default(),
            page: Default::default(),
            sidebar_slide: Slide::default(),
            sidebar_amount: 1.,
            panel_slide: Slide::default(),
            details_slide: Slide::default(),
            details_amount: 0.,
            details_inset: 0.,
            cue: {
                let p = Palette::of(cx);
                cx.new(|cx| crate::cue::CueView::new(&p, window, cx))
            },
            cue_button,
            details_float: false,
            details_card: None,
            details_room: Default::default(),
            window_title: String::new(),
            dev_tab: take_dev_tab(),
            _subs: subs,
        }
    }

    /// What Cue's button shows, whether anything of him goes on, and its words.
    #[cfg(all(test, feature = "test-support"))]
    pub(crate) fn cue_button_shows(&self, cx: &App) -> (aere_cue::Face, bool, String) {
        self.cue_button.read(cx).shown(cx)
    }

    fn update_window_title(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let title = store
            .selected
            .as_ref()
            .filter(|_| !store.artifacts_open)
            .and_then(|id| store.workspace.threads.iter().find(|t| &t.id == id))
            .map(|t| {
                let project = store
                    .workspace
                    .projects
                    .iter()
                    .find(|p| p.id == t.project_id)
                    .map(|p| p.name.as_str())
                    .unwrap_or("");
                if t.is_coordinator() {
                    return project.to_owned();
                }
                format!("{} — {project}", t.title)
            })
            .or_else(|| store.artifacts_open.then(|| "Artifacts".to_owned()))
            .or_else(|| machines::title(store))
            .unwrap_or_else(|| "Aere Agents".into());
        if title != self.window_title {
            window.set_window_title(&title);
            self.window_title = title;
            // Sibling tabs draw this title in their tab strips.
            cx.defer(crate::windows::refresh_all);
        }
    }

    pub(crate) fn on_store_event(
        &mut self,
        event: &StoreEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sync_sides(cx);
        // The panel beside a project's page has the project's tabs: files and agents of a thread that shows there come up on the thread's own page.
        if let StoreEvent::OpenFile { thread_id, .. }
        | StoreEvent::OpenTurnDiff { thread_id, .. }
        | StoreEvent::OpenAgent { thread_id, .. } = event
            && self.store.read(cx).thread_beside() == Some(thread_id)
        {
            let id = thread_id.clone();
            self.store.update(cx, |s, cx| s.select_thread(id, cx));
            self.sync_sides(cx);
        }
        match event {
            StoreEvent::OpenFile {
                thread_id,
                rel_path,
            } => {
                self.open_panel();
                let (t, r) = (thread_id.clone(), rel_path.clone());
                self.panel
                    .update(cx, |panel, cx| panel.open_file(&t, r, window, cx));
            }
            StoreEvent::OpenTurnDiff {
                thread_id,
                turn_id,
                path,
            } => {
                self.open_panel();
                let (t, u, path) = (thread_id.clone(), turn_id.clone(), path.clone());
                self.panel.update(cx, |panel, cx| {
                    panel.open_turn_diff(&t, u, path, window, cx)
                });
            }
            StoreEvent::OpenArtifact { artifact_id } => {
                let store = self.store.read(cx);
                let beside = store.selected.clone().filter(|_| !store.has_page());
                if beside.is_none() {
                    self.open_artifact_page(Some(artifact_id.clone()), window, cx);
                }
                if let Some(thread_id) = beside {
                    self.open_panel();
                    let id = artifact_id.clone();
                    self.panel.update(cx, |panel, cx| {
                        panel.open_artifact(&thread_id, id, window, cx)
                    });
                }
            }
            StoreEvent::OpenArtifactPage { artifact_id } => {
                self.open_artifact_page(artifact_id.clone(), window, cx);
            }
            StoreEvent::ArtifactDeleted { artifact_id, title } => {
                let store = self.store.clone();
                crate::project::made::says_deleted(&store, artifact_id, title, window, cx);
            }
            StoreEvent::ArtifactsChanged {
                artifact_id,
                open_in: Some(thread_id),
                by_itself,
                ..
            } => self.show_artifact(thread_id, artifact_id, *by_itself, window, cx),
            StoreEvent::TypedMeanwhile { from, to } => self.take_typed(from, to, window, cx),
            StoreEvent::AskDelete { going } => {
                let deleting = self.ensure_deleting(window, cx);
                let going = going.clone();
                deleting.update(cx, |d, cx| d.ask(going, window, cx));
            }
            // (The project's own tabs hear of these.)
            StoreEvent::ArtifactsChanged { .. }
            | StoreEvent::ProjectContextChanged { .. }
            | StoreEvent::MarketplacesChanged
            | StoreEvent::AgentHasChanged { .. }
            | StoreEvent::NotesChanged { .. }
            | StoreEvent::AllowedChanged { .. } => {}
            StoreEvent::OpenAgent { thread_id, item_id } => {
                self.open_panel();
                let (t, i) = (thread_id.clone(), item_id.clone());
                self.panel
                    .update(cx, |panel, cx| panel.open_agent(&t, i, window, cx));
            }
            StoreEvent::Notify { message, error } => {
                if *error {
                    // (The chat for it couldn't be made.)
                    self.runs_when_open = None;
                    self.opens_nothing_more();
                }
                use gpui_kit::component::WindowExt as _;
                use gpui_kit::component::notification::Notification;
                crate::reader::notes(message.clone());
                let note = Notification::new().message(message.clone());
                let note = if *error {
                    // The same error again replaces its toast rather than
                    // stacking another.
                    struct ErrorToast;
                    note.id1::<ErrorToast>(gpui_kit::SharedString::from(message.clone()))
                        .with_type(gpui_kit::component::notification::NotificationType::Error)
                } else {
                    note.with_type(gpui_kit::component::notification::NotificationType::Success)
                };
                window.push_notification(note, cx);
            }
            StoreEvent::ToolMoved(moved) => {
                crate::project::shared::says_moved(&self.store, moved, window, cx);
            }
            // (Those of the chats are in Settings, which says it itself.)
            StoreEvent::NotePutBack(note) => {
                let mut chats = self.store.read(cx).chats_projects().into_iter();
                if !chats.any(|chats| note.is_of(&chats)) {
                    note.notice().show(&self.store, window, cx);
                }
            }
            StoreEvent::NoteGone(note) => {
                let store = self.store.read(cx);
                if !store.chats_projects().contains(&note.project) {
                    let notice = note.notice(store);
                    notice.show(&self.store, window, cx);
                }
            }
            StoreEvent::AgentUpdate {
                harness,
                version,
                can_update,
            } => {
                use gpui_kit::component::WindowExt as _;

                use gpui_kit::component::notification::{Notification, NotificationType};
                let name = harness_name(harness);
                let store = self.store.clone();
                let id = harness.clone();
                crate::reader::notes(format!("{name} {version} is available"));
                let mut note = Notification::new()
                    .id1::<UpdateToast>(SharedString::from(harness.as_str().to_owned()))
                    .title(format!("{name} {version} is available"))
                    .with_type(NotificationType::Info);
                if *can_update {
                    note = note
                        .message("Update it now, or later from Settings ▸ AI Agents.")
                        .action(move |_, _, cx| {
                            let (store, id) = (store.clone(), id.clone());
                            let note = cx.entity().downgrade();
                            buttons::main("agent-update")
                                .on_row()
                                .label("Update")
                                .on_click(move |_, window, cx| {
                                    store.update(cx, |s, cx| s.update_harness(id.clone(), cx));
                                    // The progress toast takes over.
                                    let _ = note.update(cx, |n, cx| n.dismiss(window, cx));
                                })
                        })
                        // A toast with an action stays until closed unless told
                        // otherwise; the settings dot keeps the news.
                        .autohide(true);
                } else {
                    let store = self.store.clone();
                    let id = harness.as_str().to_owned();
                    note = note
                        .message("Update it the way you installed it. Click for details.")
                        .on_click(move |_, _, cx| {
                            crate::settings::open_agent(store.clone(), &id, cx)
                        });
                }
                window.push_notification(note, cx);
                cx.default_global::<UpdateToasts>()
                    .0
                    .insert(harness.as_str().to_owned(), window.window_handle());
            }
            StoreEvent::Progress { message } => {
                use gpui_kit::component::WindowExt as _;
                use gpui_kit::component::notification::{Notification, NotificationType};
                struct ProgressToast;
                window.remove_notification::<ProgressToast>(cx);
                if let Some(message) = message {
                    crate::reader::notes(message.clone());
                    window.push_notification(
                        Notification::new()
                            .message(message.clone())
                            .id::<ProgressToast>()
                            .with_type(NotificationType::Info)
                            .autohide(false),
                        cx,
                    );
                }
            }
            StoreEvent::FocusComposer { thread_id } => {
                let store = self.store.read(cx);
                let is_shown = store.selected.as_ref() == Some(thread_id)
                    || store.thread_beside() == Some(thread_id);
                let thread = store.threads.get(thread_id).filter(|_| is_shown);
                if let Some(thread) = thread.cloned() {
                    let composer = self.composer_for(&thread, window, cx);
                    composer.update(cx, |c, cx| c.focus(window, cx));
                }
            }
            StoreEvent::FormGone {
                thread_id,
                form,
                is_closed,
            } => {
                let (typed, has_keys) = form.read(cx).unsent(window, cx);
                let typed = typed.filter(|_| *is_closed);
                self.goes_on_in_composer(thread_id, typed, has_keys, window, cx);
            }
            StoreEvent::PageDriven { thread_id, page } => {
                self.page_driven(thread_id, page, window, cx)
            }
            StoreEvent::DeviceDriven { thread_id, device } => {
                self.device_driven(thread_id, device, window, cx)
            }
            StoreEvent::PageTabs { thread_id, pages } => {
                let (t, pages) = (thread_id.clone(), pages.clone());
                self.panel
                    .update(cx, |p, cx| p.sync_tabs(&t, pages.clone(), window, cx));
                self.show_handoff(&t, &pages, window, cx);
            }
            StoreEvent::ShowThreads => {
                self.leave_beside(window, cx);
                self.open_tab(Tab::Threads, window, cx);
            }
            StoreEvent::ReplyTo { thread_id, reply } => {
                self.start_reply(thread_id.clone(), reply.clone(), window, cx);
            }
            StoreEvent::Browse { url } => {
                self.open_panel();
                self.panel
                    .update(cx, |p, cx| p.show(Tab::Browser, window, cx));
                if let Some(page) = self.panel.update(cx, |p, cx| p.browser(window, cx)) {
                    page.update(cx, |v, cx| v.go(url, cx));
                }
            }
            StoreEvent::Unsent { thread_id } => self.take_unsent(thread_id, window, cx),
            // (An empty one too: the words that went may have been kept a moment after they did.)
            StoreEvent::Sent { thread_id } => {
                // (What is being typed is kept in a moment.)
                if !self.draft_saves.contains_key(thread_id)
                    && let Some(composer) = self.composers.get(thread_id).cloned()
                {
                    self.keeps_draft(thread_id, &composer, cx);
                }
            }
            StoreEvent::DraftChanged { thread_id, was } => {
                self.follow_draft(thread_id, was, window, cx)
            }
            StoreEvent::ConfirmArchive { thread_id, reason } => {
                confirm_archive(
                    thread_id.clone(),
                    reason.clone(),
                    self.store.clone(),
                    window,
                    cx,
                );
            }
            StoreEvent::OpenedBeside => self.show_beside(window, cx),
            StoreEvent::DoneBeside => self.leave_beside(window, cx),
            StoreEvent::CommandsUpdated => {
                if let Some(tid) = self.store.read(cx).active_thread().cloned()
                    && let Some(composer) = self.composers.get(&tid).cloned()
                    && gpui_kit::Focusable::focus_handle(composer.read(cx), cx).is_focused(window)
                {
                    let (text, cursor) = {
                        let c = composer.read(cx);
                        (c.value().to_string(), c.cursor())
                    };
                    if matches!(
                        crate::completion::trigger(&text, cursor),
                        Some((crate::completion::Kind::Slash, _, _))
                    ) {
                        self.refresh_completion(&tid, &composer, cx);
                    }
                }
            }
            // (A machine that asks has a card, which hears it.)
            StoreEvent::MachineAsks => {
                use gpui_kit::component::WindowExt as _;

                use gpui_kit::component::notification::Notification;
                struct WishToast;
                // The one before was answered, or gave up.
                window.remove_notification::<WishToast>(cx);
                // (On its page it can be answered at once.)
                let is_shown = crate::settings::shows(crate::settings::Section::Machines, cx);
                if self.asks_to_connect.is_none() && self.needs_allow_view(cx) {
                    let store = self.store.clone();
                    if let Some(asking) = store
                        .read(cx)
                        .machines
                        .asks
                        .as_ref()
                        .and_then(|status| status.asking.as_ref())
                        && !is_shown
                    {
                        crate::reader::notes(format!("{} wants to connect", asking.name));
                    }
                    self.asks_to_connect =
                        Some(cx.new(|cx| crate::settings::AllowView::new(&store, cx)));
                } else if !self.needs_allow_view(cx) {
                    self.asks_to_connect = None;
                }
                let asks = self.store.read(cx).machines.asks.as_ref();
                if let Some(wish) = asks.and_then(|asks| asks.wish.as_ref())
                    && !is_shown
                {
                    let name = crate::command_text::line(&wish.name, 60);
                    let words = format!("{name} wants to use a terminal");
                    let store = self.store.clone();
                    crate::reader::notes(words.clone());
                    let note = Notification::new().id::<WishToast>().title(words).action(
                        move |_, _, cx| {
                            let store = store.clone();
                            let note = cx.entity().downgrade();
                            buttons::main("machine-asks")
                                .on_row()
                                .label("Show")
                                .on_click(move |_, window, cx| {
                                    let page = Some(crate::settings::Section::Machines);
                                    crate::settings::open(store.clone(), page, cx);
                                    let _ = note.update(cx, |n, cx| n.dismiss(window, cx));
                                })
                        },
                    );
                    window.push_notification(note, cx);
                }
            }
            StoreEvent::RunCommand(command) => {
                let open = self.store.read(cx).selected.clone();
                self.runs_when_open = Some((open, command.clone()));
                self.run_when_open(window, cx);
            }
        }
        cx.notify();
    }

    /// Run what waits for a chat, if that chat is open. In another than it was
    /// meant for nobody expects it.
    fn run_when_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let Some(open) = store.selected_thread().map(|thread| thread.read(cx)) else {
            return;
        };
        let Some(model) = &open.model else {
            return;
        };
        let (id, is_new) = (open.id.clone(), model.turns.is_empty());
        if let Some((meant, command)) = self.runs_when_open.take()
            && meant.map_or(is_new, |meant| meant == id)
        {
            self.panel.update(cx, |p, cx| {
                p.run_action(&id, "Sign in", command, None, window, cx)
            });
        }
    }

    pub(crate) fn apply_dev_tab(
        &mut self,
        dev: &str,
        thread: &Entity<ThreadState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (thread_id, agent) = {
            let state = thread.read(cx);
            let model = state.model.as_ref().expect("checked");
            let agent = model.items.iter().rev().find(|i| {
                matches!(&i.body, loft_protocol::ItemBody::ToolCall { tool_kind, .. }
                    if *tool_kind == loft_protocol::ToolKind::Subagent)
            });
            (model.thread.id.clone(), agent.map(|i| i.id.clone()))
        };
        self.open_panel();
        match dev.split_once(':') {
            // `all:<hook>++<hook>`: several hooks, in order.
            Some(("all", hooks)) => {
                for hook in hooks.split("++") {
                    self.apply_dev_tab(hook, thread, window, cx);
                }
            }
            // `do:<step> <step> …`: keys, typing and the pointer, in order
            // (`dev_script` in workspace/compose.rs lists the steps).
            Some(("do", script)) => {
                self.sides.open = false;
                self.dev_script(script, thread, window, cx);
            }
            // `device:<id>`: the Device panel on that device, started if
            // it is stopped (`ios:<udid>`, `android:<avd>`).
            Some(("device", id)) => {
                let id = loft_protocol::DeviceId(id.to_owned());
                let t = thread_id.clone();
                self.panel
                    .update(cx, |p, cx| p.show_device(&t, Some(id), true, window, cx));
            }
            // `project:<name>`: that project's page.
            Some(("project", name)) => {
                let store = self.store.read(cx);
                let found = store.workspace.projects.iter().find(|p| p.name == name);
                if let Some(id) = found.map(|p| p.id.clone()) {
                    // (Not in the frame that still draws the other chat: that would stay as a pane.)
                    let store = self.store.clone();
                    cx.defer(move |cx| store.update(cx, |s, cx| s.open_project(id, cx)));
                }
            }
            // `marketplace:<name>`: that project's marketplace.
            Some(("marketplace", name)) => {
                crate::project::market::show_named(&self.store.clone(), name, window, cx);
            }
            // `projectsettings:<name>|<page>`: that project's settings.
            Some(("projectsettings", words)) => {
                crate::settings::project_card::show_named(self.store.clone(), words, window, cx);
            }
            // `newproject[:<folder>]`: the New project sheet.
            Some(("newproject", folder)) => {
                self.new_project(vec![folder.to_owned()], None, window, cx);
            }
            None if dev == "newproject" => self.new_project(vec![], None, window, cx),
            // `projecticon:<name>`: its page, with what its icon is picked from.
            Some(("projecticon", name)) => {
                let store = self.store.read(cx);
                let found = store.workspace.projects.iter().find(|p| p.name == name);
                if let Some(id) = found.map(|p| p.id.clone()) {
                    self.change_icon(id, cx);
                }
            }
            // `newchat`: a chat outside projects.
            None if dev == "newchat" => {
                (self.store).update(cx, |store, cx| store.new_chat(None, cx));
            }
            // `sidekey:<id>:down|up`: a lone modifier pressed or let go
            // (`right_option`…), through AppKit like the keyboard's.
            Some(("sidekey", rest)) => {
                if let Some((id, how)) = rest.split_once(':')
                    && let Some(key) = crate::voice::keys::SideKey::parse(id)
                {
                    crate::voice::keys::dev_press(key, how == "down");
                }
            }
            // `dictate`: the microphone button (start, or finish); with
            // `AERE_AGENTS_FAKE_MIC` the recording is that file. Combine with
            // `later:` to finish: `all:dictate++later:8000:dictate`.
            Some(("dictate", _)) | None if dev == "dictate" || dev.starts_with("dictate:") => {
                self.sides.open = false;
                self.toggle_dictation(window, cx);
            }
            // `submit`: the composer's Send button (sends what's typed, or
            // stops dictation and sends once transcribed).
            None if dev == "submit" => {
                let composer = self.composer_for(thread, window, cx);
                self.submit(&thread_id, &composer, window, cx, Way::Return);
            }
            // `later:<ms>:<hook>`: a hook, that long after launch.
            Some(("later", rest)) => {
                if let Some((ms, hook)) = rest.split_once(':')
                    && let Ok(ms) = ms.parse::<u64>()
                {
                    let (hook, thread) = (hook.to_owned(), thread.clone());
                    cx.spawn_in(window, async move |this, cx| {
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(ms))
                            .await;
                        let _ = this.update_here(cx, |this, window, cx| {
                            this.apply_dev_tab(&hook, &thread, window, cx);
                            cx.notify();
                        });
                    })
                    .detach();
                }
            }
            // `devicepick:<id>`: pick that device in the Device tab shown,
            // as its list or picker does (another tab showing it comes
            // forward).
            Some(("devicepick", id)) => {
                let id = loft_protocol::DeviceId(id.to_owned());
                if let Some(view) = self.panel.read(cx).existing_device(&thread_id) {
                    view.update(cx, |v, cx| v.pick(id, false, cx));
                }
            }
            // `devicetab:<id>`: another Device tab (as + ▸ Device does), on
            // that device, started if it is stopped.
            Some(("devicetab", id)) => {
                let id = loft_protocol::DeviceId(id.to_owned());
                let t = thread_id.clone();
                self.panel.update(cx, |p, cx| {
                    p.add_tab(Tab::Device, window, cx);
                    if let Some(view) = p.existing_device(&t) {
                        view.update(cx, |v, cx| v.choose(Some(id), true, cx));
                    }
                });
            }
            // `device3d:<id>@<yaw>,<pitch>[,<hinge>]`: the Device panel on
            // that device as a 3D model at that angle (degrees), folded to
            // `hinge` degrees if given; started if stopped.
            Some(("device3d", spec)) => {
                let (id, angles) = spec.rsplit_once('@').unwrap_or((spec, "0,0"));
                let n: Vec<f32> = angles
                    .split(',')
                    .filter_map(|v| v.trim().parse().ok())
                    .collect();
                let id = loft_protocol::DeviceId(id.to_owned());
                let t = thread_id.clone();
                let angle = (
                    n.first().copied().unwrap_or(0.),
                    n.get(1).copied().unwrap_or(0.),
                );
                let hinge = n.get(2).copied();
                self.panel.update(cx, |p, cx| {
                    p.show_device_3d(&t, id, angle, hinge, window, cx)
                });
            }
            Some(("type", text)) => {
                let composer = self.composer_for(thread, window, cx);
                let text = text.to_owned();
                let end = text.len();
                composer.update(cx, |c, cx| {
                    c.set_value(text, window, cx);
                    c.focus(window, cx);
                    c.set_selected_range(end..end, cx);
                });
                // Once the thread's commands are in.
                let tid = thread_id.clone();
                cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(2000))
                        .await;
                    let _ =
                        this.update(cx, |this, cx| this.refresh_completion(&tid, &composer, cx));
                })
                .detach();
            }
            Some(("viewclick", spec)) => {
                // `x,y[,times[,gap_ms[,after_ms]]]`: click in one of the
                // thread's views, x and y from its top left. Goes through
                // the window's own event handling, so it tests what a real
                // click does without the system's leave to post one.
                let n: Vec<f32> = spec
                    .split(',')
                    .filter_map(|v| v.trim().parse().ok())
                    .collect();
                let at = |i: usize, or: f32| n.get(i).copied().unwrap_or(or);
                let (x, y, times) = (at(0, 10.), at(1, 10.), at(2, 1.) as usize);
                let gap = std::time::Duration::from_millis(at(3, 150.) as u64);
                let after = std::time::Duration::from_millis(at(4, 3000.) as u64);
                let thread = thread.clone();
                // As the user has it: no side panel taking room from the chat.
                self.sides.open = false;
                cx.spawn_in(window, async move |_, cx| {
                    use gpui_kit::{
                        Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
                        PlatformInput, point,
                    };
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(1500))
                        .await;
                    // The thread's last view, scrolled into sight.
                    let _ = cx.update(|_, cx| {
                        thread.update(cx, |state, cx| {
                            if let Some(item) = state.last_view_item() {
                                state.reveal(item, cx);
                            }
                        })
                    });
                    cx.background_executor().timer(after).await;
                    for i in 0..times {
                        let Ok(Some(bounds)) = cx.update(|_, cx| thread.read(cx).a_view_bounds(cx))
                        else {
                            tracing::info!("dev: no view to click in");
                            return;
                        };
                        let position = bounds.origin + point(px(x), px(y));
                        let (button, modifiers) = (MouseButton::Left, Modifiers::default());
                        let steps = [
                            PlatformInput::MouseMove(MouseMoveEvent {
                                position,
                                pressed_button: None,
                                modifiers,
                            }),
                            PlatformInput::MouseDown(MouseDownEvent {
                                button,
                                position,
                                modifiers,
                                click_count: 1,
                                first_mouse: false,
                            }),
                            PlatformInput::MouseUp(MouseUpEvent {
                                button,
                                position,
                                modifiers,
                                click_count: 1,
                            }),
                        ];
                        for step in steps {
                            let _ = cx.update(|window, cx| {
                                window.dispatch_event(step, cx);
                            });
                            cx.background_executor()
                                .timer(std::time::Duration::from_millis(40))
                                .await;
                        }
                        tracing::info!(click = i + 1, "dev: clicked in a view");
                        cx.background_executor().timer(gap).await;
                    }
                })
                .detach();
            }
            Some(("click", spec)) => {
                self.sides.open = false;
                // Several, one after another: `x,y,after_ms;x,y,after_ms`; a step
                // `move x,y,after_ms` only moves the pointer.
                for click in spec.split(';') {
                    dev_click(click.to_owned(), window, cx);
                }
            }
            Some(("hover", spec)) => {
                // `x,y[,after_ms]`: the pointer comes to rest at window
                // coordinates (hover cards and tooltips, for a screenshot).
                let n: Vec<f32> = spec
                    .split(',')
                    .filter_map(|v| v.trim().parse().ok())
                    .collect();
                let at = |i: usize, or: f32| n.get(i).copied().unwrap_or(or);
                let position = gpui_kit::point(px(at(0, 10.)), px(at(1, 10.)));
                let after = std::time::Duration::from_millis(at(2, 2500.) as u64);
                cx.spawn_in(window, async move |_, cx| {
                    cx.background_executor().timer(after).await;
                    let _ = cx.update(|window, cx| {
                        window.dispatch_event(
                            gpui_kit::PlatformInput::MouseMove(gpui_kit::MouseMoveEvent {
                                position,
                                pressed_button: None,
                                modifiers: gpui_kit::Modifiers::default(),
                            }),
                            cx,
                        );
                    });
                })
                .detach();
            }
            Some(("wheel", spec)) => {
                // `x,y,dy[,after_ms]`: one wheel turn of `dy` pixels at
                // window coordinates, as a trackpad sends it, with the
                // details card open (its lists scroll).
                self.sides.open = false;
                self.details_open = true;
                let n: Vec<f32> = spec
                    .split(',')
                    .filter_map(|v| v.trim().parse().ok())
                    .collect();
                let at = |i: usize, or: f32| n.get(i).copied().unwrap_or(or);
                let position = gpui_kit::point(px(at(0, 10.)), px(at(1, 10.)));
                let dy = at(2, -60.);
                let after = std::time::Duration::from_millis(at(3, 2500.) as u64);
                cx.spawn_in(window, async move |_, cx| {
                    cx.background_executor().timer(after).await;
                    let _ = cx.update(|window, cx| {
                        window.dispatch_event(
                            gpui_kit::PlatformInput::MouseMove(gpui_kit::MouseMoveEvent {
                                position,
                                pressed_button: None,
                                modifiers: gpui_kit::Modifiers::default(),
                            }),
                            cx,
                        );
                        window.dispatch_event(
                            gpui_kit::PlatformInput::Scroll(gpui_kit::ScrollEvent {
                                position,
                                delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(
                                    px(0.),
                                    px(dy),
                                )),
                                ..Default::default()
                            }),
                            cx,
                        );
                    });
                })
                .detach();
            }
            Some(("viewkeys", spec)) => {
                // `x,y,after_ms`: click a field of the thread's view, type
                // "abc", press Cmd+A, type "z" (so the field holds "z" if
                // the shortcut reached the page), all as the system sends
                // them.
                let n: Vec<f32> = spec
                    .split(',')
                    .filter_map(|v| v.trim().parse().ok())
                    .collect();
                let at = |i: usize, or: f32| n.get(i).copied().unwrap_or(or);
                let (x, y) = (at(0, 10.), at(1, 10.));
                let after = std::time::Duration::from_millis(at(2, 3000.) as u64);
                let thread = thread.clone();
                self.sides.open = false;
                cx.spawn_in(window, async move |_, cx| {
                    use gpui_kit::{Modifiers, MouseMoveEvent, PlatformInput, point};
                    let executor = cx.background_executor().clone();
                    let pause = |ms: u64| executor.timer(std::time::Duration::from_millis(ms));
                    pause(1500).await;
                    let _ = cx.update(|_, cx| {
                        thread.update(cx, |state, cx| {
                            if let Some(item) = state.last_view_item() {
                                state.reveal(item, cx);
                            }
                        })
                    });
                    executor.timer(after).await;
                    let Ok(Some((embed, bounds))) = cx.update(|_, cx| {
                        let state = thread.read(cx);
                        state.a_view_embed().zip(state.a_view_bounds(cx))
                    }) else {
                        tracing::info!("dev: no native view to type in");
                        return;
                    };
                    let _ = cx.update(|window, cx| {
                        window.dispatch_event(
                            PlatformInput::MouseMove(MouseMoveEvent {
                                position: bounds.origin + point(px(x), px(y)),
                                pressed_button: None,
                                modifiers: Modifiers::default(),
                            }),
                            cx,
                        );
                    });
                    pause(500).await;
                    let host =
                        |cx: &mut gpui_kit::AsyncWindowContext,
                         act: &dyn Fn(&loft_browser::ViewHost)| {
                            let _ = cx.update(|_, cx| {
                                if let Some(host) = embed.read(cx).host() {
                                    act(host);
                                }
                            });
                        };
                    host(cx, &|h| h.click_at(x, y));
                    pause(500).await;
                    host(cx, &|h| h.type_keys("abc", false));
                    pause(500).await;
                    host(cx, &|h| h.type_keys("a", true));
                    pause(500).await;
                    host(cx, &|h| h.type_keys("z", false));
                    tracing::info!("dev: typed abc, Cmd+A, z in a native view");
                })
                .detach();
            }
            Some(("viewnative", spec)) => {
                // `x,y[,times[,gap_ms[,after_ms]]]`: real clicks in a view
                // that is a page of the app's own, through the window as
                // the system sends them (the pointer moved onto it first,
                // which is what makes the page live).
                let n: Vec<f32> = spec
                    .split(',')
                    .filter_map(|v| v.trim().parse().ok())
                    .collect();
                let at = |i: usize, or: f32| n.get(i).copied().unwrap_or(or);
                let (x, y, times) = (at(0, 10.), at(1, 10.), at(2, 1.) as usize);
                let gap = std::time::Duration::from_millis(at(3, 150.) as u64);
                let after = std::time::Duration::from_millis(at(4, 3000.) as u64);
                // `…,wheel_lines,back(0|1),away(0|1),return_after_ms`.
                let (wheel, back, away) = (at(5, 0.) as i32, at(6, 0.) > 0., at(7, 0.) > 0.);
                let return_after = at(8, 0.) as u64;
                // `…,cold(0|1)`: click the picture, without the pointer
                // having come onto the view first.
                let cold = at(9, 0.) > 0.;
                // `…,again(0|1)`: a while after the pointer left, it comes
                // onto the view once more.
                let again = at(10, 0.) > 0.;
                let thread = thread.clone();
                self.sides.open = false;
                cx.spawn_in(window, async move |_, cx| {
                    use gpui_kit::{Modifiers, MouseMoveEvent, PlatformInput, point};
                    let executor = cx.background_executor().clone();
                    let pause = |ms: u64| executor.timer(std::time::Duration::from_millis(ms));
                    pause(1500).await;
                    let _ = cx.update(|_, cx| {
                        thread.update(cx, |state, cx| {
                            if let Some(item) = state.last_view_item() {
                                state.reveal(item, cx);
                            }
                        })
                    });
                    executor.timer(after).await;
                    let Ok(Some((embed, bounds))) = cx.update(|_, cx| {
                        let state = thread.read(cx);
                        state.a_view_embed().zip(state.a_view_bounds(cx))
                    }) else {
                        tracing::info!("dev: no native view to click in");
                        return;
                    };
                    if !cold {
                        let _ = cx.update(|window, cx| {
                            window.dispatch_event(
                                PlatformInput::MouseMove(MouseMoveEvent {
                                    position: bounds.origin + point(px(x), px(y)),
                                    pressed_button: None,
                                    modifiers: Modifiers::default(),
                                }),
                                cx,
                            );
                        });
                    }
                    pause(500).await;
                    for i in 0..times {
                        let _ = cx.update(|_, cx| {
                            if let Some(host) = embed.read(cx).host() {
                                if cold {
                                    host.click_in_window(bounds.origin + point(px(x), px(y)));
                                } else {
                                    host.click_at(x, y);
                                }
                            }
                        });
                        tracing::info!(click = i + 1, "dev: clicked in a native view");
                        executor.timer(gap).await;
                    }
                    // Then, if asked: the wheel over it, the pointer back on
                    // it, the pointer away from it.
                    if wheel != 0 {
                        let _ = cx.update(|_, cx| {
                            if let Some(host) = embed.read(cx).host() {
                                host.wheel_at(x, y, wheel);
                            }
                        });
                        tracing::info!(wheel, "dev: turned the wheel over a native view");
                        pause(900).await;
                    }
                    let move_to = |position| {
                        PlatformInput::MouseMove(MouseMoveEvent {
                            position,
                            pressed_button: None,
                            modifiers: Modifiers::default(),
                        })
                    };
                    if back {
                        let at = cx
                            .update(|_, cx| thread.read(cx).a_view_bounds(cx))
                            .ok()
                            .flatten()
                            .map(|b| b.origin + point(px(x), px(40.)));
                        if let Some(at) = at {
                            let _ = cx.update(|window, cx| {
                                window.dispatch_event(move_to(at), cx);
                            });
                            tracing::info!("dev: the pointer is back on the view");
                            pause(900).await;
                        }
                    }
                    if away {
                        let _ = cx.update(|window, cx| {
                            window.dispatch_event(move_to(point(px(600.), px(20.))), cx);
                        });
                        tracing::info!("dev: the pointer left the view");
                    }
                    if again {
                        pause(1500).await;
                        let at = cx
                            .update(|_, cx| thread.read(cx).a_view_bounds(cx))
                            .ok()
                            .flatten()
                            .map(|b| b.origin + point(px(x), px(y)));
                        if let Some(at) = at {
                            let _ = cx.update(|window, cx| {
                                window.dispatch_event(move_to(at), cx);
                            });
                            tracing::info!("dev: the pointer came onto the view again");
                        }
                    }
                    // After a while out of sight, back to the view.
                    if return_after > 0 {
                        pause(return_after).await;
                        let _ = cx.update(|_, cx| {
                            thread.update(cx, |state, cx| {
                                if let Some(item) = state.last_view_item() {
                                    state.reveal(item, cx);
                                }
                            })
                        });
                        tracing::info!("dev: scrolled back to the view");
                    }
                })
                .detach();
            }
            Some(("addproject", text)) => {
                let text = text.to_owned();
                cx.defer_in(window, move |this, window, cx| {
                    let picker = this.add_project(None, window, cx);
                    picker.update(cx, |p, cx| p.type_text(&text, window, cx));
                });
            }
            Some(("automations", what)) => {
                // `automations:list|new|edit`: the Automations page, its
                // editor on a new one or on the first.
                self.sides.open = false;
                self.store.update(cx, |s, _| s.automations_open = true);
                let store = self.store.clone();
                let page = self
                    .automations_page
                    .get_or_insert_with(|| {
                        cx.new(|_| crate::automations::AutomationsPage::new(store))
                    })
                    .clone();
                // `automations:new;click:x,y`: then a click in the window.
                let (what, click) = match what.split_once(";click:") {
                    Some((w, c)) => (w.to_owned(), Some(c.to_owned())),
                    None => (what.to_owned(), None),
                };
                page.update(cx, |page, cx| page.dev_open(&what, window, cx));
                if let Some(spec) = click {
                    dev_click(spec, window, cx);
                }
            }
            Some(("settings", section)) => {
                // `settings:<section>@end`: scrolled to its end.
                let section = match section.strip_suffix("@end") {
                    Some(section) => {
                        crate::settings::dev_scroll_to_end();
                        section
                    }
                    None => section,
                };
                let section = crate::settings::Section::parse(section);
                crate::settings::open(self.store.clone(), section, cx);
                // `AERE_AGENTS_DEV_CLICK=x,y[,after_ms]`: then a click in it.
                if let Some(spec) = loft_config::env_string("DEV_CLICK") {
                    dev_click(spec, window, cx);
                }
            }
            // `agent:<harness>`: Settings ▸ Agents on that agent (and
            // `AERE_AGENTS_DEV_CLICK`, as for `settings:`).
            Some(("agent", harness)) => {
                crate::settings::open_agent(self.store.clone(), harness, cx);
                if let Some(spec) = loft_config::env_string("DEV_CLICK") {
                    dev_click(spec, window, cx);
                }
            }
            // `update:<harness>`: install that agent's newer release, as
            // its Update button does, 4 s in (once its toast is up).
            Some(("update", harness)) => {
                let harness = HarnessId(harness.to_owned());
                cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(4))
                        .await;
                    let _ = this.update(cx, |this, cx| {
                        this.store.update(cx, |s, cx| s.update_harness(harness, cx))
                    });
                })
                .detach();
            }
            Some(("attach", path)) => {
                let paths = vec![std::path::PathBuf::from(path)];
                self.attach_paths(thread_id.clone(), paths, cx);
            }
            Some(("fork", harness)) => {
                let (t, h) = (thread_id.clone(), HarnessId(harness.into()));
                self.store.update(cx, |s, cx| s.fork_thread(t, h, None, cx));
            }
            Some(("annotate", url)) => {
                self.panel
                    .update(cx, |p, cx| p.show(Tab::Browser, window, cx));
                if let Some(browser) = self.panel.update(cx, |p, cx| p.browser(window, cx)) {
                    browser.update(cx, |b, cx| {
                        b.go(url, cx);
                        b.set_annotating(true, cx);
                    });
                }
            }
            Some(("panes", n)) => {
                // The n most recent threads, side by side (tests).
                self.sides.open = false;
                let n: usize = n.parse().unwrap_or(2);
                let others: Vec<ThreadId> = self
                    .store
                    .read(cx)
                    .workspace
                    .threads
                    .iter()
                    .filter(|t| {
                        t.id != thread_id && t.status != ThreadStatus::Archived && t.is_started()
                    })
                    .take(n.saturating_sub(1))
                    .map(|t| t.id.clone())
                    .collect();
                self.store.update(cx, |s, cx| {
                    for id in &others {
                        s.ensure_thread(id, cx);
                    }
                    // Side by side, then stacked under the first ones.
                    let all: Vec<ThreadId> =
                        std::iter::once(thread_id.clone()).chain(others).collect();
                    let cols = all.len().div_ceil(2).max(1);
                    let mut layout: Vec<Vec<ThreadId>> = vec![Vec::new(); cols.min(all.len())];
                    for (i, id) in all.into_iter().enumerate() {
                        let n = layout.len();
                        layout[i % n].push(id);
                    }
                    s.layout = layout;
                    cx.notify();
                });
            }
            Some(("card", which)) => {
                self.sides.open = false;
                let kind = match which {
                    "usage" => loft_protocol::AgentInfoKind::Usage,
                    "status" => loft_protocol::AgentInfoKind::Status,
                    _ => loft_protocol::AgentInfoKind::Context,
                };
                let client = self.store.read(cx).client();
                thread.update(cx, |t, cx| {
                    t.add_card(kind, client, cx);
                    // Unfold every section (tests).
                    let ix = t.cards.len() - 1;
                    t.card_ui(
                        ix,
                        |c| c.expanded = vec!["messages", "mcp", "memory", "skills", "agents"],
                        cx,
                    );
                });
            }
            Some(("peek", n)) => {
                self.sides.open = false;
                self.peek = n.parse().ok().map(|n| (thread_id.clone(), n));
            }
            Some(("sendstop", text)) => {
                // Send, then stop whatever subagents are running (tests).
                self.sides.open = false;
                self.details_open = true;
                let id = thread_id.clone();
                let text = text.to_owned();
                self.store
                    .update(cx, |s, cx| s.send_message(id.clone(), text, Vec::new(), cx));
                let (store, th) = (self.store.clone(), thread.clone());
                cx.spawn(async move |_, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(25))
                        .await;
                    cx.update(|cx| {
                        let running: Vec<_> = th
                            .read(cx)
                            .model
                            .as_ref()
                            .map(|m| {
                                m.items
                                    .iter()
                                    .filter(|i| {
                                        i.parent_id.is_none()
                                            && crate::items::subagent_status(m, i).running
                                            && matches!(&i.body, loft_protocol::ItemBody::ToolCall { tool_kind, .. }
                                                if *tool_kind == loft_protocol::ToolKind::Subagent)
                                    })
                                    .map(|i| i.id.clone())
                                    .collect()
                            })
                            .unwrap_or_default();
                        for item in running {
                            store.update(cx, |s, cx| s.stop_subagent(id.clone(), item, cx));
                        }
                    });
                })
                .detach();
            }
            Some(("send", text)) => {
                self.sides.open = false;
                let id = thread_id.clone();
                let text = text.to_owned();
                self.store
                    .update(cx, |s, cx| s.send_message(id, text, Vec::new(), cx));
            }
            // `queue:first|second|…` queues each.
            Some(("queue", text)) => {
                self.sides.open = false;
                for part in text.split('|') {
                    let queued = crate::store::Outgoing::new(part.to_owned(), Vec::new());
                    let id = thread_id.clone();
                    self.store.update(cx, |s, cx| s.enqueue(id, queued, cx));
                }
            }
            Some(("file", path)) => {
                let path = path.to_owned();
                self.panel
                    .update(cx, |p, cx| p.open_file(&thread_id, path, window, cx));
            }
            Some(("docnote", spec)) => {
                // `path|x,y;x1,y1,x2,y2;x,y!|note[|send]`: open a document,
                // turn notes on, click each point or drag from one to the
                // other (window coordinates) and leave the note there (after
                // a `!` the note box is left open instead); with `send`, send
                // the message after.
                let mut parts = spec.split('|');
                let path = parts.next().unwrap_or_default().to_owned();
                // Where the pointer goes down, where it comes up, and whether
                // the note box is then left open.
                struct Step {
                    from: (f32, f32),
                    to: (f32, f32),
                    open: bool,
                }
                let points: Vec<Step> = parts
                    .next()
                    .unwrap_or_default()
                    .split(';')
                    .filter_map(|p| {
                        let (p, open) = match p.trim().strip_suffix('!') {
                            Some(p) => (p, true),
                            None => (p.trim(), false),
                        };
                        let n: Vec<f32> =
                            p.split(',').filter_map(|v| v.trim().parse().ok()).collect();
                        match n.as_slice() {
                            [x, y] => Some(Step {
                                from: (*x, *y),
                                to: (*x, *y),
                                open,
                            }),
                            [x1, y1, x2, y2] => Some(Step {
                                from: (*x1, *y1),
                                to: (*x2, *y2),
                                open,
                            }),
                            _ => None,
                        }
                    })
                    .collect();
                let note = parts.next().unwrap_or("A note").to_owned();
                let send = parts.next() == Some("send");
                self.panel.update(cx, |p, cx| {
                    p.open_file(&thread_id, path.clone(), window, cx)
                });
                let (tid, thread) = (thread_id.clone(), thread.clone());
                cx.spawn_in(window, async move |this, cx| {
                    let executor = cx.background_executor().clone();
                    let pause = |ms: u64| executor.timer(std::time::Duration::from_millis(ms));
                    let doc = |this: &Self, cx: &gpui_kit::App| {
                        this.panel.read(cx).doc_preview(&tid, &path, cx)
                    };
                    // The file is read through the daemon, then parsed.
                    pause(2500).await;
                    let _ = this.update(cx, |this, cx| {
                        if let Some(doc) = doc(this, cx) {
                            doc.update(cx, |d, cx| d.set_annotating(true, cx));
                        }
                    });
                    pause(600).await;
                    for Step { from, to, open } in points {
                        use gpui_kit::{
                            Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
                            PlatformInput,
                        };
                        let at = |(x, y): (f32, f32)| gpui_kit::point(px(x), px(y));
                        let (button, modifiers) = (MouseButton::Left, Modifiers::default());
                        let mut steps = vec![PlatformInput::MouseDown(MouseDownEvent {
                            button,
                            position: at(from),
                            modifiers,
                            click_count: 1,
                            first_mouse: false,
                        })];
                        if from != to {
                            // A drag passes through the points between.
                            for i in 1..=8 {
                                let t = i as f32 / 8.;
                                steps.push(PlatformInput::MouseMove(MouseMoveEvent {
                                    position: at((
                                        from.0 + (to.0 - from.0) * t,
                                        from.1 + (to.1 - from.1) * t,
                                    )),
                                    pressed_button: Some(button),
                                    modifiers,
                                }));
                            }
                        }
                        steps.push(PlatformInput::MouseUp(MouseUpEvent {
                            button,
                            position: at(to),
                            modifiers,
                            click_count: 1,
                        }));
                        for step in steps {
                            let _ = cx.update(|window, cx| {
                                window.dispatch_event(step, cx);
                            });
                            pause(60).await;
                        }
                        pause(300).await;
                        if open {
                            continue;
                        }
                        let _ = this.update_here(cx, |this, window, cx| {
                            if let Some(doc) = doc(this, cx) {
                                doc.update(cx, |d, cx| d.finish_note(&note, window, cx));
                            }
                        });
                        pause(300).await;
                    }
                    tracing::info!("dev: notes left on a document");
                    if send {
                        // A PDF's page pictures are drawn first.
                        pause(2500).await;
                        let _ = this.update_here(cx, |this, window, cx| {
                            let composer = this.composer_for(&thread, window, cx);
                            this.submit(&tid, &composer, window, cx, Way::Return);
                        });
                    }
                })
                .detach();
            }
            // Run one of the project's actions, by name.
            Some(("action", name)) => {
                self.sides.open = false;
                self.run_action(thread_id.clone(), name.to_owned(), window, cx);
            }
            // The palette with a query typed, a moment after launch (once
            // what it lists for the thread, like its project's actions, is
            // in).
            Some(("palette", query)) => {
                self.sides.open = false;
                let query = query.to_owned();
                cx.spawn_in(window, async move |this, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(1500))
                        .await;
                    let _ = this.update_here(cx, |this, window, cx| {
                        crate::palette::open_with(cx.entity(), &this.store, &query, window, cx)
                    });
                })
                .detach();
            }
            _ => match dev {
                "branches" => self.branch_picker_open = true,
                "work" => {
                    // Unfold every turn's work.
                    self.sides.open = false;
                    let turns: Vec<_> = thread
                        .read(cx)
                        .model
                        .as_ref()
                        .map(|m| m.turns.iter().map(|t| t.id.clone()).collect())
                        .unwrap_or_default();
                    thread.update(cx, |t, cx| {
                        for turn in &turns {
                            t.toggle_work(turn, cx);
                        }
                    });
                }
                "closesidebar" => {
                    // Shut the sidebar a moment after launch (animation tests).
                    self.sides.open = false;
                    cx.spawn(async move |this, cx| {
                        cx.background_executor()
                            .timer(std::time::Duration::from_secs(5))
                            .await;
                        let _ = this.update(cx, |this, cx| {
                            this.sidebar_open = false;
                            cx.notify();
                        });
                    })
                    .detach();
                }
                "maximize" => {
                    self.panel
                        .update(cx, |p, cx| p.show(Tab::Files, window, cx));
                    self.panel.update(cx, |p, cx| p.set_maximized(true, cx));
                }
                "details" => {
                    self.sides.open = false;
                    self.details_open = true;
                }
                "addproject" => {
                    self.sides.open = false;
                    cx.defer_in(window, |this, window, cx| {
                        this.add_project(None, window, cx);
                    });
                }
                "models" => {
                    self.sides.open = false;
                    self.opens_choice(&thread_id, Menu::Model, window, cx);
                }
                "modes" => {
                    self.sides.open = false;
                    self.opens_choice(&thread_id, Menu::Permissions, window, cx);
                }
                "changes" => self
                    .panel
                    .update(cx, |p, cx| p.show(Tab::Changes, window, cx)),
                "terminal" => self
                    .panel
                    .update(cx, |p, cx| p.show(Tab::Terminal, window, cx)),
                // A shell in the side panel, and the panel shut a moment
                // later: what size the shell is told as the panel slides
                // away (`list_terminals` on the daemon's socket says).
                "terminalshut" => {
                    self.panel
                        .update(cx, |p, cx| p.show(Tab::Terminal, window, cx));
                    cx.spawn_in(window, async move |this, cx| {
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(2500))
                            .await;
                        let _ = this.update(cx, |this, cx| {
                            this.sides.open = false;
                            cx.notify();
                        });
                    })
                    .detach();
                }
                "dock" => self.toggle_terminal(window, cx),
                "history" => self.open_earlier_chats(window, cx),
                "browser" => self
                    .panel
                    .update(cx, |p, cx| p.show(Tab::Browser, window, cx)),
                "device" => self
                    .panel
                    .update(cx, |p, cx| p.show(Tab::Device, window, cx)),
                // The Device tab's tools drawer, open (once the tab has
                // drawn its device: opened in the very frame that launches
                // it, the window stopped drawing).
                "devicetools" => {
                    let t = thread_id.clone();
                    cx.spawn_in(window, async move |this, cx| {
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(2500))
                            .await;
                        let _ = this.update(cx, |this, cx| {
                            if let Some(view) = this.panel.read(cx).existing_device(&t) {
                                view.update(cx, |v, cx| v.toggle_tools(cx));
                            }
                        });
                    })
                    .detach();
                }
                // The Device tab's device floating over the chat.
                "devicefloat" => {
                    let t = thread_id.clone();
                    self.float_device(&t, None, window, cx);
                }
                // As if less motion were set in the system.
                "lessmotion" => {
                    self.sides.open = false;
                    cx.set_reduce_motion(true);
                }
                // Another browser tab, as the panel's + menu opens one.
                "browsertab" => {
                    self.open_panel();
                    self.panel
                        .update(cx, |p, cx| p.add_tab(Tab::Browser, window, cx));
                }
                // Exercise the thread menu's actions (screenshots/tests).
                "merge" => {
                    let t = thread_id.clone();
                    bring_in::ask(t, &self.store, window, cx);
                }
                "archive" => {
                    let t = thread_id.clone();
                    self.store.update(cx, |s, cx| s.set_done(t, true, cx));
                }
                "palette" => crate::palette::open(cx.entity(), &self.store, window, cx),
                "rename" => self.start_rename(thread_id.clone(), window, cx),
                "undo" => {
                    let last = thread
                        .read(cx)
                        .model
                        .as_ref()
                        .and_then(|m| Some((m.turns.last()?.id.clone(), 0)));
                    if let Some((turn, later)) = last {
                        crate::items::confirm_revert(
                            self.store.clone(),
                            thread_id.clone(),
                            turn,
                            later,
                            false,
                            window,
                            cx,
                        );
                    }
                }
                "newtab" => {
                    // A second thread in a native tab next to this one.
                    let other = self
                        .store
                        .read(cx)
                        .workspace
                        .threads
                        .iter()
                        .filter(|t| t.id != thread_id && t.status != ThreadStatus::Archived)
                        .map(|t| t.id.clone())
                        .next();
                    if let Some(other) = other {
                        self.store.update(cx, |s, cx| s.open_pane(other, cx));
                    }
                }
                "agent" => {
                    if let Some(item) = agent {
                        self.panel
                            .update(cx, |p, cx| p.open_agent(&thread_id, item, window, cx));
                    }
                }
                _ => self
                    .panel
                    .update(cx, |p, cx| p.show(Tab::Files, window, cx)),
            },
        }
    }

    /// An agent drives the browser: show it, run the command, answer.
    fn browser_in_panel(&self, cx: &gpui_kit::App) -> bool {
        self.sides.is_out() && self.panel.read(cx).active_tab(cx) == Some(Tab::Browser)
    }

    /// A note left on the page: it waits as a chip in the composer, and a
    /// picture of the page with its numbered pins is attached.
    fn add_annotation(
        &mut self,
        thread_id: &ThreadId,
        note: &loft_protocol::PageNote,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let thread_id = thread_id.clone();
        self.page_notes
            .entry(thread_id.clone())
            .or_default()
            .push(note.clone());
        cx.notify();
        let Some(browser) = self.panel.read(cx).existing_browser(&thread_id, cx) else {
            return;
        };
        let Some(task) = browser.update(cx, |b, cx| b.capture(cx)) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let Some(png) = task.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                // Only while the notes are still waiting.
                if this.page_notes.get(&thread_id).is_none_or(|n| n.is_empty()) {
                    return;
                }
                let Some(image) = crate::attachments::PendingImage::png(PAGE_NOTES_IMAGE, png)
                else {
                    return;
                };
                let list = this.attachments.entry(thread_id.clone()).or_default();
                match list.iter().position(|a| a.name == PAGE_NOTES_IMAGE) {
                    Some(ix) => list[ix] = image,
                    None if list.len() < crate::attachments::MAX_IMAGES => list.push(image),
                    None => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// A note left on a document: it waits as a chip in the composer. For a
    /// PDF, a picture of each page with notes, pins drawn on, is attached.
    fn add_doc_note(
        &mut self,
        thread_id: &ThreadId,
        path: &str,
        note: &crate::panel::docs::DocNote,
        cx: &mut Context<Self>,
    ) {
        self.doc_notes
            .entry(thread_id.clone())
            .or_default()
            .push((path.to_owned(), note.clone()));
        self.refresh_doc_pictures(thread_id, path, cx);
        cx.notify();
    }

    /// The pictures attached for a PDF's notes, made again from the notes
    /// its preview still shows.
    fn refresh_doc_pictures(&mut self, thread_id: &ThreadId, path: &str, cx: &mut Context<Self>) {
        let prefix = doc_notes_image_prefix(path);
        let task = self
            .panel
            .read(cx)
            .doc_preview(thread_id, path, cx)
            .and_then(|doc| doc.read(cx).note_pictures(cx));
        let Some(task) = task else {
            // No notes on pages left (or not a PDF): no pictures either.
            if let Some(images) = self.attachments.get_mut(thread_id) {
                images.retain(|a| !a.name.starts_with(&prefix));
            }
            return;
        };
        let (thread_id, path) = (thread_id.clone(), path.to_owned());
        cx.spawn(async move |this, cx| {
            let pictures = task.await;
            let _ = this.update(cx, |this, cx| {
                // Only while notes on this file are still waiting.
                let waiting = this
                    .doc_notes
                    .get(&thread_id)
                    .is_some_and(|notes| notes.iter().any(|(p, _)| *p == path));
                let list = this.attachments.entry(thread_id.clone()).or_default();
                list.retain(|a| !a.name.starts_with(&prefix));
                if waiting {
                    for (page, png) in pictures {
                        if list.len() >= crate::attachments::MAX_IMAGES {
                            break;
                        }
                        let name = format!("{prefix}{page}.png");
                        if let Some(image) = crate::attachments::PendingImage::png(&name, png) {
                            list.push(image);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Chips for notes left on the page and on documents, each removable.
    fn note_chips(
        &self,
        thread_id: &ThreadId,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let page_notes = self
            .page_notes
            .get(thread_id)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let doc_notes = self
            .doc_notes
            .get(thread_id)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let diff_notes = self
            .diff_notes
            .get(thread_id)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let picked = self.picked_part(thread_id, cx);
        let has_no_notes = page_notes.is_empty() && doc_notes.is_empty() && diff_notes.is_empty();
        if has_no_notes && picked.is_none() {
            return None;
        }
        let chip = |id: String, n: u32, what: String, note: String, tooltip: String| {
            h_flex()
                .id(SharedString::from(id))
                .gap_1p5()
                .items_center()
                .max_w(px(300.))
                .pl_1()
                .pr_1()
                .py(px(3.))
                .rounded(px(8.))
                .border_1()
                .border_color(p.accent.opacity(0.35))
                .bg(p.accent.opacity(0.08))
                .text_xs()
                .holds(tooltip.clone())
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(tooltip.clone()).build(window, cx)
                })
                .child(
                    div()
                        .flex_none()
                        .size(px(16.))
                        .rounded(px(8.))
                        .bg(p.accent)
                        .text_color(p.accent_foreground)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(10.))
                        .font_weight(FontWeight::BOLD)
                        .child(n.max(1).to_string()),
                )
                .child(
                    div()
                        .flex_none()
                        .max_w(px(120.))
                        .truncate()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.foreground)
                        .child(what),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(p.muted_foreground)
                        .child(note),
                )
        };
        let remove = |id: String| {
            div()
                .id(SharedString::from(id))
                .flex_none()
                .cursor_pointer()
                .p(px(2.))
                .rounded(px(5.))
                .text_color(p.muted_foreground)
                .hover(|d| d.bg(p.selected).text_color(p.foreground))
                .says("Remove this note")
                .child(Icon::new(IconName::X).xsmall())
        };
        let mut row = h_flex().gap_1p5().flex_wrap().px_3().pt_2();
        if let Some((view, part)) = picked {
            row = row.child(crate::project::design::chip(view, &part, p));
        }
        for (ix, note) in page_notes.iter().enumerate() {
            let tid = thread_id.clone();
            let what = if note.rect.is_some() {
                "Area".to_owned()
            } else if note.label.is_empty() {
                match note.tag.as_str() {
                    "svg" => "Icon",
                    "img" | "picture" => "Image",
                    "video" => "Video",
                    "a" => "Link",
                    "button" => "Button",
                    "input" | "textarea" | "select" => "Field",
                    _ => "Element",
                }
                .to_owned()
            } else {
                note.label.chars().take(24).collect()
            };
            row = row.child(
                chip(
                    format!("note-{ix}"),
                    note.n,
                    what,
                    note.note.clone(),
                    describe_note(note),
                )
                .child(
                    remove(format!("note-remove-{ix}"))
                        .claims_press()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.remove_note(&tid, ix, cx);
                        })),
                ),
            );
        }
        for (ix, (path, note)) in doc_notes.iter().enumerate() {
            let tid = thread_id.clone();
            let file = path.rsplit('/').next().unwrap_or(path);
            row = row.child(
                chip(
                    format!("doc-note-{ix}"),
                    note.n,
                    note.chip.clone(),
                    note.note.clone(),
                    format!("{file}: {}", note.what),
                )
                .child(
                    remove(format!("doc-note-remove-{ix}"))
                        .claims_press()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.remove_doc_note(&tid, ix, cx);
                        })),
                ),
            );
        }
        for (ix, note) in diff_notes.iter().enumerate() {
            let tid = thread_id.clone();
            let note_id = note.id;
            row = row.child(
                chip(
                    format!("diff-note-chip-{note_id}"),
                    (ix + 1) as u32,
                    note.chip_label(),
                    note.note.clone(),
                    format!("{}: {}", note.location(), note.note),
                )
                .child(
                    remove(format!("diff-note-chip-remove-{note_id}"))
                        .claims_press()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.remove_diff_note(&tid, note_id, cx);
                        })),
                ),
            );
        }
        Some(row.into_any_element())
    }

    /// What is picked on the design beside this chat. It goes with the next message, and stays picked.
    fn picked_part(
        &self,
        thread_id: &ThreadId,
        cx: &App,
    ) -> Option<(
        Entity<crate::project::artifact::ArtifactView>,
        loft_protocol::DesignPart,
    )> {
        let store = self.store.read(cx);
        let is_beside = store.selected.as_ref() == Some(thread_id) && !store.has_page();
        if !is_beside || !self.sides.is_out() {
            return None;
        }
        let view = self.panel.read(cx).artifact_shown(thread_id)?;
        let part = view.read(cx).part()?.clone();
        Some((view.clone(), part))
    }

    /// Dock a reply-to quote bar (`a6` Option A) above `thread_id`'s composer and focus it.
    pub(crate) fn start_reply(
        &mut self,
        thread_id: ThreadId,
        reply: crate::reply::ReplyRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.replying_to.insert(thread_id.clone(), reply);
        if let Some(composer) = self.composers.get(&thread_id).cloned() {
            composer.update(cx, |c, cx| c.focus(window, cx));
        }
        cx.notify();
    }

    /// Dismiss the docked reply-to quote bar for `thread_id`. Returns whether one was open.
    pub(crate) fn cancel_reply(&mut self, thread_id: &ThreadId, cx: &mut Context<Self>) -> bool {
        let removed = self.replying_to.remove(thread_id).is_some();
        if removed {
            cx.notify();
        }
        removed
    }

    fn remove_diff_note(&mut self, thread_id: &ThreadId, note_id: u64, cx: &mut Context<Self>) {
        if let Some(list) = self.diff_notes.get_mut(thread_id) {
            list.retain(|n| n.id != note_id);
        }
        if let Some(changes) = self.panel.read(cx).changes_view(thread_id) {
            changes.update(cx, |c, cx| c.remove_note(note_id, cx));
        }
        cx.notify();
    }

    fn send_diff_review(
        &mut self,
        thread_id: &ThreadId,
        scope_label: &str,
        files: &[String],
        cx: &mut Context<Self>,
    ) {
        let mut prompt = format!(
            "Review {scope_label} carefully for bugs, edge cases, regressions, security issues, and missing tests. Report concrete findings with file paths and line numbers."
        );
        if !files.is_empty() {
            prompt.push_str("\n\nChanged files:\n");
            for f in files.iter().take(40) {
                prompt.push_str(&format!("- `{f}`\n"));
            }
            if files.len() > 40 {
                prompt.push_str(&format!("- … and {} more\n", files.len() - 40));
            }
        }
        let id = thread_id.clone();
        if self.is_running(thread_id, cx) {
            let msg = crate::store::Outgoing::new(prompt, Vec::new());
            self.store.update(cx, |s, cx| s.enqueue(id, msg, cx));
        } else {
            self.store
                .update(cx, |s, cx| s.send_message(id, prompt, Vec::new(), cx));
        }
    }

    fn remove_doc_note(&mut self, thread_id: &ThreadId, ix: usize, cx: &mut Context<Self>) {
        let Some(list) = self.doc_notes.get_mut(thread_id) else {
            return;
        };
        if ix >= list.len() {
            return;
        }
        let (path, note) = list.remove(ix);
        // Its pin leaves the document, and its page's picture is made again.
        if let Some(doc) = self.panel.read(cx).doc_preview(thread_id, &path, cx) {
            doc.update(cx, |doc, cx| doc.remove_note(note.n, cx));
        }
        self.refresh_doc_pictures(thread_id, &path, cx);
        cx.notify();
    }

    fn remove_note(&mut self, thread_id: &ThreadId, ix: usize, cx: &mut Context<Self>) {
        if let Some(list) = self.page_notes.get_mut(thread_id)
            && ix < list.len()
        {
            let note = list.remove(ix);
            let empty = list.is_empty();
            if empty {
                // No notes left: the picture of them goes too.
                if let Some(images) = self.attachments.get_mut(thread_id) {
                    images.retain(|a| a.name != PAGE_NOTES_IMAGE);
                }
            }
            // And its pin leaves the page.
            if let Some(browser) = self.panel.read(cx).existing_browser(thread_id, cx) {
                browser.update(cx, |b, cx| {
                    if empty {
                        b.clear_annotations(cx);
                    } else {
                        b.remove_annotation(note.n, cx);
                    }
                });
            }
        }
        cx.notify();
    }

    /// An agent is using `thread_id`'s browser tab: let the user watch, in
    /// the panel if it shows the browser, else in a floating mini preview.
    fn page_driven(
        &mut self,
        thread_id: &ThreadId,
        page: &loft_protocol::PageInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.store.read(cx).selected.as_ref() != Some(thread_id) {
            return;
        }
        if !self.browser_in_panel(cx) {
            self.browser_preview = true;
        }
        let page = page.clone();
        let shown = self.panel.update(cx, |p, cx| {
            let view = p.tab_of(thread_id, page.clone(), window, cx)?;
            // The panel shows the browser: the tab the agent uses, unless
            // that would take away a tab of the person's own (an agent's
            // other tabs wait beside it, ADR-0017 §9).
            let persons = p.shown_page(thread_id).is_some_and(|v| {
                v.read(cx).tab_id() != Some(&page.id) && !v.read(cx).agent_opened()
            });
            if p.active_tab(cx) == Some(Tab::Browser) && !persons {
                p.show_page(thread_id, &page.id, window, cx);
            }
            Some(view)
        });
        if let Some(view) = shown {
            view.update(cx, |b, cx| b.watch(cx));
            self.browser_preview_page = Some(page.id);
        }
        cx.notify();
    }

    /// An agent uses a simulator or emulator for a thread: with the thread
    /// open here and no Device panel showing, show that device. Only for
    /// the first use in a while: closed meanwhile, it stays closed.
    fn device_driven(
        &mut self,
        thread_id: &ThreadId,
        device: &loft_protocol::DeviceInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        const AGAIN_AFTER: std::time::Duration = std::time::Duration::from_secs(60);
        let now = web_time::Instant::now();
        let key = (thread_id.clone(), device.id.clone());
        let before = self.device_driven.insert(key, now);
        if self.store.read(cx).selected.as_ref() != Some(thread_id) {
            return;
        }
        let showing =
            self.sides.is_out() && self.panel.read(cx).active_tab(cx) == Some(Tab::Device);
        let view = self.panel.read(cx).existing_device(thread_id);
        if showing && let Some(view) = view {
            match view.read(cx).chosen() {
                // Showing the list: show the device the agent uses.
                None => {
                    let id = device.id.clone();
                    view.update(cx, |v, cx| v.choose(Some(id), false, cx));
                }
                // Showing it already.
                Some(id) if *id == device.id => {}
                // Showing another: float the one the agent uses (first use
                // in a while only, below).
                Some(_) => {
                    if !before.is_some_and(|at| now.duration_since(at) < AGAIN_AFTER) {
                        self.float_device(thread_id, Some(device.id.clone()), window, cx);
                    }
                }
            }
            return;
        }
        if before.is_some_and(|at| now.duration_since(at) < AGAIN_AFTER) {
            return;
        }
        // Like the browser's mini preview: over the conversation, leaving
        // the panel as it is.
        self.float_device(thread_id, Some(device.id.clone()), window, cx);
    }

    /// Float `thread_id`'s device (`id`, or the one its Device tab shows)
    /// over the conversation, out of the side panel.
    fn float_device(
        &mut self,
        thread_id: &ThreadId,
        id: Option<loft_protocol::DeviceId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let floated = self
            .panel
            .update(cx, |p, cx| p.float_device(thread_id, id, window, cx));
        let Some((_, others)) = floated else {
            return;
        };
        // The Device tab was all the panel had: nothing left to show there.
        if !others {
            self.sides.open = false;
        }
        self.device_preview = true;
        cx.notify();
    }

    /// Whether the side panel shows the thread's floating device.
    fn device_in_panel(&self, cx: &gpui_kit::App) -> bool {
        let Some(thread) = self.store.read(cx).selected.clone() else {
            return false;
        };
        let panel = self.panel.read(cx);
        self.sides.is_out()
            && panel
                .floating_device(&thread)
                .is_some_and(|v| panel.shows_device(&thread, v.entity_id()))
    }

    /// Whether the conversation area is wide enough to dock the details card.
    fn can_dock(&self) -> bool {
        self.details_room.get() >= DOCK_MIN
    }

    /// The conversation, with the details card docked beside it when open
    /// and there is room.
    fn with_details_dock(
        &mut self,
        body: AnyElement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = self.store.read(cx).selected.clone();
        let amount = self.details_amount;
        let float = self.details_float;
        let dock = match (&selected, amount > 0.) {
            (Some(id), true) => {
                if self
                    .details_card
                    .as_ref()
                    .is_none_or(|c| c.read(cx).thread_id() != id)
                {
                    self.details_card = crate::details::docked(
                        window,
                        cx.weak_entity(),
                        self.store.clone(),
                        id.clone(),
                        cx,
                    );
                }
                self.details_card.clone()
            }
            _ => None,
        };
        let room = self.details_room.clone();
        h_flex()
            .size_full()
            .relative()
            .child(
                gpui_kit::canvas(
                    move |bounds, window, _| {
                        let width = f32::from(bounds.size.width);
                        let before = room.get();
                        room.set(width);
                        // Crossing the line docks or undocks the card.
                        if (before >= DOCK_MIN) != (width >= DOCK_MIN) {
                            window.refresh();
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(body),
            )
            .children(dock.map(|card| {
                div()
                    .debug_selector(|| "details".into())
                    .when(float, |d| d.absolute().top_0().right_0())
                    .flex_none()
                    .w(px(DOCK_WIDTH * amount))
                    .h_full()
                    .overflow_hidden()
                    .child(
                        // As tall as the conversation at most: a long card scrolls.
                        v_flex()
                            .w(px(DOCK_WIDTH))
                            .h_full()
                            .pt_3()
                            .pr_3()
                            .pb_3()
                            .child(card),
                    )
                    .into_any_element()
            }))
            .into_any_element()
    }

    /// Lazily create the usage popover card on first open.
    pub(crate) fn usage_card(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Entity<crate::usage_card::UsageCard> {
        let store = self.store.clone();
        self.usage_card
            .get_or_insert_with(|| cx.new(|_| crate::usage_card::UsageCard::new(store)))
            .clone()
    }

    fn needs_allow_view(&self, cx: &App) -> bool {
        self.store
            .read(cx)
            .machines
            .asks
            .as_ref()
            .is_some_and(|status| status.asking.is_some() || !status.screen_shares.is_empty())
    }

    fn ensure_deleting(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<deleting::DeletingView> {
        if let Some(deleting) = &self.deleting {
            return deleting.clone();
        }
        let (store, place) = (self.store.clone(), self.place.clone());
        let entity = cx.new(|cx| deleting::DeletingView::new(store, place, window, cx));
        self.deleting = Some(entity.clone());
        entity
    }

    /// Drop per-thread UI state for threads no longer in the workspace, and cap
    /// cached empty composers for background threads so RAM stays bounded.
    fn prune_gone_threads(&mut self, cx: &App) {
        let store = self.store.read(cx);
        if !store.has_workspace() {
            return;
        }
        let exists = |id: &ThreadId| store.workspace.thread(id).is_some();
        self.composers.retain(|id, _| exists(id));
        self.composer_subs.retain(|id, _| exists(id));
        self.observed
            .retain(|id, _| exists(id) && store.threads.contains_key(id));
        self.composer_placeholder.retain(|id, _| exists(id));
        self.timeline_widths.retain(|id, _| exists(id));
        self.draft_saves.retain(|id, _| exists(id));
        self.drafts_followed.retain(|id, _| exists(id));
        self.drafts_restored.retain(exists);
        self.typed.retain(exists);
        self.attachments.retain(|id, _| exists(id));
        self.pasted.retain(|id, _| exists(id));
        self.page_notes.retain(|id, _| exists(id));
        self.doc_notes.retain(|id, _| exists(id));
        self.diff_notes.retain(|id, _| exists(id));
        self.replying_to.retain(|id, _| exists(id));
        self.device_driven.retain(|(id, _), _| exists(id));
        self.change_cards.retain(|_, (id, _)| exists(id));
        self.new_chat.rooms.retain(|id, _| exists(id));

        const MAX_IDLE_COMPOSERS: usize = 8;
        if self.composers.len() > MAX_IDLE_COMPOSERS {
            let excess = self.composers.len() - MAX_IDLE_COMPOSERS;
            let evict: Vec<ThreadId> = self
                .composers
                .iter()
                .filter(|(id, composer)| {
                    store.pane_at(id).is_none()
                        && store.selected.as_ref() != Some(*id)
                        && store.thread_beside() != Some(*id)
                        && !self.typed.contains(*id)
                        && self.attachments.get(*id).is_none_or(Vec::is_empty)
                        && self.pasted.get(*id).is_none_or(Vec::is_empty)
                        && self.page_notes.get(*id).is_none_or(Vec::is_empty)
                        && self.doc_notes.get(*id).is_none_or(Vec::is_empty)
                        && self.diff_notes.get(*id).is_none_or(Vec::is_empty)
                        && !self.replying_to.contains_key(*id)
                        && self.dictation.as_ref().is_none_or(|d| d.thread_id != **id)
                        && composer.read(cx).value().is_empty()
                })
                .map(|(id, _)| id.clone())
                .take(excess)
                .collect();
            for id in evict {
                self.composers.remove(&id);
                self.composer_subs.remove(&id);
                self.composer_placeholder.remove(&id);
            }
        }
    }

    /// The conversation with the terminal dock under it (sliding in and
    /// out, then resizable by its top edge).
    fn with_terminal_dock(
        &mut self,
        body: AnyElement,
        show: bool,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let amount = self.dock_slide.update(show, window, cx);
        if amount <= 0. {
            return body;
        }
        let panel = self.panel.clone();
        let dock = self
            .dock
            .get_or_insert_with(|| cx.new(|cx| crate::panel::dock::TerminalDock::new(panel, cx)))
            .clone();
        chat_parts::terminal_dock(
            "terminal-dock",
            body,
            dock.into_any_element(),
            amount,
            self.dock_height.get(),
            self.dock_height.clone(),
            p,
        )
    }

    /// Show a panel tab (never closes the panel, unlike [`Self::show_tab`]).
    pub(crate) fn open_tab(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        self.open_panel();
        self.panel
            .update(cx, |panel, cx| panel.show(tab, window, cx));
        cx.notify();
    }

    /// One more tab of `tab`'s kind.
    pub(crate) fn add_tab(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        self.open_panel();
        self.panel
            .update(cx, |panel, cx| panel.add_tab(tab, window, cx));
        cx.notify();
    }

    /// Where a chat of a project that hasn't begun will work: in the project's folder, or in a new worktree. It says so from then on.
    pub(crate) fn asks_place(
        &mut self,
        thread_id: &ThreadId,
        is_worktree: bool,
        cx: &mut Context<Self>,
    ) {
        self.branch_asked = None;
        self.store.update(cx, |s, cx| {
            s.set_thread_workspace(thread_id.clone(), is_worktree, None, cx)
        });
        cx.notify();
    }

    /// The list of branches a new worktree can start from.
    pub(crate) fn asks_branch(&mut self, thread_id: &ThreadId, cx: &mut Context<Self>) {
        let is_worktree = (self.store.read(cx).workspace.thread(thread_id))
            .is_some_and(|thread| thread.workspace.is_new_worktree());
        if !is_worktree {
            self.asks_place(thread_id, true, cx);
        }
        // (The list comes with the row it stands on: not at all where there can be no worktree.)
        self.branch_asked = Some(thread_id.clone());
        cx.notify();
    }

    pub(crate) fn show_tab(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        let already =
            self.sides.is_out() && self.panel.read(cx).active_tab(cx).as_ref() == Some(&tab);
        if already {
            self.toggle_panel(window, cx);
        } else {
            self.open_panel();
            self.panel
                .update(cx, |panel, cx| panel.show(tab, window, cx));
        }
        cx.notify();
    }

    /// Ctrl+`: open the terminal dock (with a shell) and focus it; when
    /// open, focus it, or hide it if it has focus already.
    pub(crate) fn toggle_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.store.read(cx).selected.is_none() {
            return;
        }
        if self.dock_open && self.panel.read(cx).docked_focused(window, cx) {
            self.hide_dock(window, cx);
            return;
        }
        self.dock_open = true;
        self.panel
            .update(cx, |p, cx| p.ensure_docked(true, window, cx));
        cx.notify();
    }

    /// Hide the terminal dock, handing focus back to the composer.
    fn hide_dock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let had_focus = self.panel.read(cx).docked_focused(window, cx);
        self.dock_open = false;
        if had_focus
            && let Some(id) = self.store.read(cx).selected.clone()
            && let Some(composer) = self.composers.get(&id)
        {
            composer.update(cx, |c, cx| c.focus(window, cx));
        }
        cx.notify();
    }

    pub(crate) fn composer_of(&self, thread: &ThreadId) -> Option<&Entity<TextareaState>> {
        self.composers.get(thread)
    }

    pub(crate) fn composer_for(
        &mut self,
        thread: &Entity<ThreadState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TextareaState> {
        let id = thread.read(cx).id.clone();
        if !self.observed.contains_key(&id) {
            // (An agent may write in a chat that isn't on the screen any more. The inbox shows something of every chat.)
            let sub = cx.observe_in(thread, window, |this, thread, window, cx| {
                let id = thread.read(cx).id.clone();
                this.look_for_the_stopped(&id, window, cx);
                let store = this.store.read(cx);
                let id = &thread.read(cx).id;
                if store.inbox_open || store.panes().contains(id) || store.is_seen(id) {
                    cx.notify();
                }
            });
            self.observed.insert(id.clone(), sub);
        }
        let is_beside = self.store.read(cx).thread_beside() == Some(&id);
        let is_put_away = self.store.read(cx).is_put_away(&id);
        let placeholder_now = (thread.read(cx).model.as_ref()).map(|model| {
            if is_put_away {
                return "This project is archived. Unarchive it to carry on.".into();
            }
            let project = self.project_of(&model.thread, cx);
            composer_placeholder(model, project, self.sends_immediately(), is_beside)
        });
        if let Some(c) = self.composers.get(&id).cloned() {
            // Keep the placeholder in sync: a suggestion came or went, or
            // the agent changed.
            if let Some(text) = placeholder_now
                && self.composer_placeholder.get(&id) != Some(&text)
            {
                c.update(cx, |c, cx| c.set_placeholder(text.clone(), window, cx));
                self.composer_placeholder.insert(id.clone(), text);
            }
            return c;
        }
        let placeholder = placeholder_now.unwrap_or_default();
        let composer = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 9)
                .submit_on_enter(true)
                .placeholder(placeholder.clone())
        });
        let thread_id = id.clone();
        let sub =
            cx.subscribe_in(
                &composer,
                window,
                move |this, state, event, window, cx| match event {
                    InputEvent::PressEnter { shift: false, .. } => {
                        if this.is_enter_of_before(cx) {
                            return;
                        }
                        if this.is_leaders_return(&thread_id, window, cx) {
                            return;
                        }
                        this.submit(&thread_id, state, window, cx, Way::Return);
                    }
                    InputEvent::Change => {
                        // (Nobody typed: nothing to complete or to keep.)
                        let followed = this.drafts_followed.remove(&thread_id);
                        if followed.is_some_and(|text| *state.read(cx).value() == *text) {
                            return;
                        }
                        this.box_changed();
                        // (A prompt recalled with ↑ is not being typed:
                        // nothing to complete, and ↑↓ stay recall's.)
                        if !this.shows_recalled(&thread_id, state, cx) {
                            this.refresh_completion(&thread_id, state, cx);
                        }
                        this.queue_draft_save(&thread_id, state, cx);
                        // The sidebar lists a new thread once something is
                        // typed for it (and stops when that is deleted).
                        let typed = !state.read(cx).value().trim().is_empty();
                        let was = if typed {
                            !this.typed.insert(thread_id.clone())
                        } else {
                            this.typed.remove(&thread_id)
                        };
                        if was != typed {
                            cx.notify();
                        }
                    }
                    // However the keyboard came here: what the keys do is for this chat.
                    InputEvent::Focus => this.store.update(cx, |s, cx| {
                        let is_beside = s.thread_beside() == Some(&thread_id);
                        s.set_beside_active(is_beside, cx);
                    }),
                    InputEvent::Blur if this.completion.take().is_some() => cx.notify(),
                    _ => {}
                },
            );
        self.composer_subs.insert(id.clone(), sub);
        self.composer_placeholder.insert(id.clone(), placeholder);
        self.composers.insert(id, composer.clone());
        composer
    }

    /// Save the composer's text as the thread's draft once typing pauses.
    fn queue_draft_save(
        &mut self,
        thread_id: &ThreadId,
        composer: &Entity<TextareaState>,
        cx: &mut Context<Self>,
    ) {
        let id = thread_id.clone();
        let composer = composer.downgrade();
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(400))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.draft_saves.remove(&id);
                if let Some(composer) = composer.upgrade() {
                    this.keeps_draft(&id, &composer, cx);
                }
            });
        });
        // Replacing the task cancels the previous wait.
        self.draft_saves.insert(thread_id.clone(), task);
    }

    /// The same, at once.
    fn keeps_draft(
        &mut self,
        thread_id: &ThreadId,
        composer: &Entity<TextareaState>,
        cx: &mut Context<Self>,
    ) {
        self.draft_saves.remove(thread_id);
        let text = composer.read(cx).value().to_string();
        let id = thread_id.clone();
        (self.store).update(cx, |store, cx| store.set_draft(id, text, cx));
    }

    /// What is in the box is what was kept of it, and in another window (or on
    /// a phone) the person went on with that, or sent it: the box does too.
    /// (Undo brings back what was in it.)
    fn follow_draft(
        &mut self,
        thread_id: &ThreadId,
        was: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // (Something was typed here just now.)
        if self.draft_saves.contains_key(thread_id) {
            return;
        }
        let Some(composer) = self.composers.get(thread_id).cloned() else {
            return;
        };
        let holds = composer.read(cx).value().to_string();
        let is = self.store.read(cx).draft_kept(thread_id).to_owned();
        if holds.trim() != was.trim() || holds.trim() == is.trim() {
            return;
        }
        match is.is_empty() {
            true => self.typed.remove(thread_id),
            false => self.typed.insert(thread_id.clone()),
        };
        self.drafts_followed.insert(thread_id.clone(), is.clone());
        // (Its list is about words that are gone.)
        self.completion.take_if(|it| it.thread_id == *thread_id);
        composer.update(cx, |c, cx| {
            let end = is.len();
            c.replace_all(is, window, cx);
            c.set_selected_range(end..end, cx);
        });
        cx.notify();
    }

    /// Whether an Enter in the message box was meant for a form that was
    /// there just before.
    fn is_enter_of_before(&self, cx: &App) -> bool {
        let now = cx.background_executor().now();
        let just_came = &self.store.read(cx).requests_just_came;
        just_came.borrow_mut().is_enter_of_before(now)
    }

    /// Whether the message box holds nothing that would be sent.
    fn is_box_empty(
        &self,
        thread_id: &ThreadId,
        composer: &Entity<TextareaState>,
        cx: &App,
    ) -> bool {
        composer.read(cx).value().trim().is_empty()
            && !self.is_dictating(thread_id)
            && self.attachments.get(thread_id).is_none_or(|a| a.is_empty())
            && self.pasted.get(thread_id).is_none_or(|p| p.is_empty())
            && self.page_notes.get(thread_id).is_none_or(|n| n.is_empty())
            && self.doc_notes.get(thread_id).is_none_or(|n| n.is_empty())
            && self.diff_notes.get(thread_id).is_none_or(|n| n.is_empty())
    }

    /// ⌘↩ in the composer: send what's typed into the running turn right away.
    fn steer(
        &mut self,
        thread_id: &ThreadId,
        composer: &Entity<TextareaState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_enter_of_before(cx) {
            return;
        }
        self.submit(thread_id, composer, window, cx, Way::Steer);
    }

    /// Send what's typed. While the agent works it goes the way its own
    /// terminal does it (`workspace/message_box.rs`).
    fn submit(
        &mut self,
        thread_id: &ThreadId,
        composer: &Entity<TextareaState>,
        window: &mut Window,
        cx: &mut Context<Self>,
        way: Way,
    ) {
        // (What was typed before its project was put away stays.)
        if self.store.read(cx).is_put_away(thread_id)
            || self.submit_while_dictating(thread_id, window, cx, way)
        {
            return;
        }
        let typed = composer.read(cx).value().trim().to_owned();
        self.completion = None;
        let typed = match self.run_typed(thread_id, composer, typed, window, cx) {
            slash::Typed::Done => return,
            slash::Typed::Message(typed) => typed,
        };
        if self.takes_only_words(thread_id, &typed, cx) {
            // It has no place for files or notes, and they are never dropped unsaid.
            let said =
                "takes only typed words. The files and selection stay here for your next message.";
            let name = typed.split_whitespace().next().unwrap_or_default();
            self.note(thread_id, format!("Codex's {name} {said}"), false, cx);
            return;
        }
        let has_images = self
            .attachments
            .get(thread_id)
            .is_some_and(|a| !a.is_empty());
        let pasted = self.pasted.get(thread_id).cloned().unwrap_or_default();
        let notes = self.page_notes.get(thread_id).cloned().unwrap_or_default();
        let doc_notes = self.doc_notes.get(thread_id).cloned().unwrap_or_default();
        let diff_notes = self.diff_notes.get(thread_id).cloned().unwrap_or_default();
        // Reports shown as cards, not sent: Claude's `/context` and
        // `/usage`, Codex's `/status`.
        let harness = self
            .store
            .read(cx)
            .workspace
            .threads
            .iter()
            .find(|t| &t.id == thread_id)
            .map(|t| t.harness.as_str().to_owned())
            .unwrap_or_default();
        let report = {
            use loft_protocol::{AgentInfoKind, HarnessId};
            match (harness.as_str(), typed.as_str()) {
                (HarnessId::CLAUDE | HarnessId::KIRO, "/context") => Some(AgentInfoKind::Context),
                (HarnessId::CLAUDE, "/usage" | "/cost") => Some(AgentInfoKind::Usage),
                (HarnessId::CODEX, "/status" | "/usage") => Some(AgentInfoKind::Status),
                (HarnessId::ANTIGRAVITY, "/usage") => Some(AgentInfoKind::Usage),
                _ => None,
            }
        };
        // App-level commands Aere Agents runs itself across every agent.
        let no_notes = notes.is_empty() && doc_notes.is_empty() && diff_notes.is_empty();
        // (One of that name that the agent has itself is the agent's.)
        let is_the_agents = typed.strip_prefix('/').is_some_and(|name| {
            let name = name.split_whitespace().next().unwrap_or_default();
            (self.listed_commands(thread_id, cx).iter()).any(|c| c.name == name)
        });
        if pasted.is_empty() && no_notes && !is_the_agents {
            crate::attention::request_browser_permission();
            let done = match typed.as_str() {
                "/model" => {
                    self.opens_choice(thread_id, Menu::Model, window, cx);
                    true
                }
                "/permissions" => {
                    self.opens_choice(thread_id, Menu::Permissions, window, cx);
                    true
                }
                "/diff" => {
                    self.show_page_of(thread_id, cx);
                    self.open_tab(Tab::Changes, window, cx);
                    true
                }
                "/verify" => {
                    self.show_page_of(thread_id, cx);
                    self.run_verify(window, cx);
                    true
                }
                "/inbox" => {
                    self.open_inbox(cx);
                    true
                }
                "/issues" => {
                    self.open_issue_picker(window, cx);
                    true
                }
                "/prompts" => {
                    self.open_prompt_library(false, window, cx);
                    true
                }
                "/pr" => {
                    self.open_pr_dialog(window, cx);
                    true
                }
                "/board" => {
                    self.open_board(cx);
                    true
                }
                "/skills" | "/rules" => {
                    self.open_context_inspector(window, cx);
                    true
                }
                "/btw" => {
                    self.show_page_of(thread_id, cx);
                    self.open_btw(None, window, cx);
                    true
                }
                other if other.starts_with("/btw ") => {
                    self.show_page_of(thread_id, cx);
                    let q = other.trim_start_matches("/btw ").trim().to_owned();
                    self.open_btw((!q.is_empty()).then_some(q), window, cx);
                    true
                }
                "/new" => {
                    self.new_thread(None, None, cx);
                    true
                }
                "/fork" => {
                    let tid = thread_id.clone();
                    let h = HarnessId(harness.clone());
                    self.store
                        .update(cx, |s, cx| s.fork_thread(tid, h, None, cx));
                    true
                }
                _ => false,
            };
            if done {
                self.fill_box(thread_id, composer, "", window, cx);
                cx.notify();
                return;
            }
        }
        if let Some(kind) = report.filter(|_| pasted.is_empty() && no_notes)
            && let Some(thread) = self.store.read(cx).threads.get(thread_id).cloned()
        {
            self.fill_box(thread_id, composer, "", window, cx);
            let client = self.store.read(cx).client();
            thread.update(cx, |t, cx| t.add_card(kind, client, cx));
            return;
        }
        if typed.is_empty() && !has_images && pasted.is_empty() && no_notes {
            return;
        }
        // Pasted blocks follow what was typed.
        let mut parts = Vec::new();
        let is_typed = !typed.is_empty();
        if is_typed || !pasted.is_empty() {
            let pasted = pasted.iter().map(String::as_str);
            parts.push(aere_box::paste::joined(&typed, pasted));
        }
        if !notes.is_empty() {
            parts.push(notes_block(&notes));
        }
        if !doc_notes.is_empty() {
            let images = self.attachments.get(thread_id).into_iter().flatten();
            let pictured: Vec<&str> = images.map(|a| a.name.as_str()).collect();
            parts.push(doc_notes_block(&doc_notes, &pictured));
        }
        if !diff_notes.is_empty() {
            parts.push(crate::panel::changes::diff_notes_block(&diff_notes));
        }
        let text = parts.join("\n\n");
        // Into the running turn is still that, with a question open too.
        let answers = (is_typed && way == Way::Return)
            .then(|| self.answered_by(thread_id, &text, cx))
            .flatten();
        // (An agent's own command takes nothing after it, and an answer is the person's words.)
        let is_command = typed.strip_prefix('/').is_some_and(|rest| {
            // ("/tmp/plan.md" is none.)
            !(rest.split_whitespace().next()).is_some_and(|name| name.contains('/'))
        });
        let part = (!is_command && answers.is_none())
            .then(|| self.picked_part(thread_id, cx))
            .flatten();
        let text = crate::project::design::with_part(text, part.as_ref().map(|(_, part)| part));
        // (No room in line: it stays in the box.)
        if answers.is_none() && !self.has_room_for_one_more(thread_id, window, cx) {
            return;
        }
        let (text, reply_meta) = if !is_command && answers.is_none() {
            match self.replying_to.remove(thread_id) {
                Some(reply) => {
                    let formatted = crate::reply::format_prompt(&reply, &text);
                    (formatted, Some(reply.to_meta()))
                }
                None => (text, None),
            }
        } else {
            (text, None)
        };
        self.forget_note(thread_id);
        self.pasted.remove(thread_id);
        if !notes.is_empty() {
            self.page_notes.remove(thread_id);
            // Sent: take the pins off the page and leave annotation mode.
            if let Some(browser) = self.panel.read(cx).existing_browser(thread_id, cx) {
                browser.update(cx, |b, cx| {
                    b.clear_annotations(cx);
                    b.set_annotating(false, cx);
                });
            }
        }
        if !doc_notes.is_empty() {
            self.doc_notes.remove(thread_id);
            // Sent: take the pins off the documents and stop annotating them.
            let mut files: Vec<&str> = Vec::new();
            for (path, _) in &doc_notes {
                if !files.contains(&path.as_str()) {
                    files.push(path);
                }
            }
            for path in files {
                if let Some(doc) = self.panel.read(cx).doc_preview(thread_id, path, cx) {
                    doc.update(cx, |doc, cx| {
                        doc.clear_notes(cx);
                        doc.set_annotating(false, cx);
                    });
                }
            }
        }
        if !diff_notes.is_empty() {
            self.diff_notes.remove(thread_id);
            if let Some(changes) = self.panel.read(cx).changes_view(thread_id) {
                changes.update(cx, |c, cx| c.clear_notes(cx));
            }
        }
        let images = self.attachments.remove(thread_id).unwrap_or_default();
        self.store.update(cx, |store, cx| {
            crate::media::typed(store, thread_id, &typed, cx);
        });
        self.fill_box(thread_id, composer, "", window, cx);
        let message = crate::store::Outgoing::new(text, images).with_reply(reply_meta);
        self.cue.update(cx, |cue, cx| cue.sent(cx));
        let id = thread_id.clone();
        match answers {
            Some((_, Some(form))) => {
                // An answer is words. Its files go before it.
                if !message.images.is_empty() {
                    let files = "This goes with my answer.".into();
                    let files = crate::store::Outgoing::new(files, message.images);
                    self.store
                        .update(cx, |store, cx| store.steer(id, files, cx));
                }
                form.update(cx, |form, cx| form.say(message.text, window, cx));
                self.keeps_draft(thread_id, composer, cx);
            }
            Some((asked, None)) => {
                self.store
                    .update(cx, |store, cx| store.answer(id, asked, message, cx));
                self.keeps_draft(thread_id, composer, cx);
            }
            None => {
                self.hand_in(id, message, way, cx);
                // Not in a moment: the window may be closed by then, and the
                // words that went would be back in the box the next time.
                self.keeps_draft(thread_id, composer, cx);
            }
        }
    }

    /// The question that `message` answers, which the person had time to read; and
    /// its form when that takes the answer. (Else the engine does: one
    /// question, and nothing begun in its form.)
    fn answered_by(
        &self,
        thread_id: &ThreadId,
        message: &str,
        cx: &App,
    ) -> Option<(
        loft_protocol::RequestId,
        Option<Entity<crate::ask::AskForm>>,
    )> {
        if !loft_protocol::can_be_answer(message) {
            return None;
        }
        let store = self.store.read(cx);
        let asked = question_in(store.threads.get(thread_id)?.read(cx).model.as_ref()?)?;
        let form = self.ask_forms.get(&asked.id)?;
        let just_came = store.requests_just_came.borrow();
        let now = cx.background_executor().now();
        if !just_came.was_there_to_read(&form.read(cx).seen_as(), now) {
            return None;
        }
        if form.read(cx).is_sent() {
            return None;
        }
        let takes_it = form.read(cx).takes_a_message(cx);
        Some((asked.id.clone(), takes_it.then(|| form.clone())))
    }

    /// The thread at a glance: a tick per message you sent, down the left
    /// edge. Hover one to peek at it and its reply; click to go there.
    fn turn_map(
        &mut self,
        thread: &Entity<ThreadState>,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        // (The command bar goes to one of them too.)
        if !theme::extras(cx) {
            return None;
        }
        let state = thread.read(cx);
        let model = state.model.as_ref()?;
        let tid = state.id.clone();
        let items = &model.items;
        // A tick per message you sent: first those of the turns not here yet
        // (a long thread's outline), then each one's row and item.
        let first = model.first_ordinal();
        let mut marks: Vec<TurnMark> = model
            .outline
            .iter()
            .enumerate()
            .filter(|(_, o)| first.is_none_or(|first| o.message.ordinal < first))
            .filter(|(_, o)| !crate::store::is_news(&o.message.body))
            .map(|(outline, o)| TurnMark::Earlier {
                outline,
                id: o.message.id.clone(),
            })
            .collect();
        let earlier = marks.len();
        marks.extend(
            state
                .rows
                .iter()
                .enumerate()
                .filter_map(|(row_ix, row)| match row {
                    crate::store::Row::Item(i)
                        if matches!(
                            items[*i].body,
                            loft_protocol::ItemBody::UserMessage { .. }
                        ) && !crate::store::is_news(&items[*i].body) =>
                    {
                        Some(TurnMark::Row {
                            row: row_ix,
                            item: *i,
                        })
                    }
                    _ => None,
                }),
        );
        if marks.len() < 2 {
            return None;
        }
        // Only in the margin beside the text, never over it: rows keep at
        // least 24 pt clear, so a narrow pane gets a slimmer rail.
        let width = self.timeline_widths.get(&tid).map_or(0., |w| w.get());
        let content = f32::from(crate::chat_zoom::palette(p, cx).content_width).min(width);
        let margin = (width - content) / 2. + 24.;
        if width <= 0. || margin < 20. {
            return None;
        }
        let compact = margin < 40.;
        let (inset, long, mid, short) = if compact {
            (4., 15., 12., 7.)
        } else {
            (12., 20., 16., 10.)
        };
        // Lit: the messages on screen; with none in view (deep in a long
        // reply), the last one scrolled past.
        let visible = state.visible_messages.borrow().clone();
        let lit: Vec<usize> = if visible.is_empty() {
            let top = state.scroller.read(cx).logical_scroll_top().item_ix;
            vec![
                marks
                    .iter()
                    .rposition(|m| matches!(m, TurnMark::Row { row, .. } if *row <= top))
                    .unwrap_or(earlier),
            ]
        } else {
            marks
                .iter()
                .enumerate()
                .filter(|(_, m)| matches!(m, TurnMark::Row { row, .. } if visible.contains(row)))
                .map(|(ix, _)| ix)
                .collect()
        };
        // All of it is there already: nowhere to go.
        if lit.len() == marks.len() {
            return None;
        }
        let spacing = match marks.len() {
            0..=40 => 14.,
            41..=80 => 8.,
            _ => 5.,
        };
        let scroller = state.scroller.clone();
        let mut rail = v_flex()
            .w(px(if compact { 22. } else { 34. }))
            .items_start();
        let shown = ticks_shown(marks.len(), lit.first().copied().unwrap_or(0));
        // (Nothing says that the pointer left a tick that went away.)
        self.peek
            .take_if(|(thread, ix)| *thread == tid && !shown.contains(ix));
        // The card's words are made for the tick under the pointer alone:
        // they take a walk through the thread's items, and this runs for
        // every tick on every paint.
        let peeked = self
            .peek
            .as_ref()
            .filter(|(thread, _)| *thread == tid)
            .and_then(|(_, ix)| {
                let peek = match marks.get(*ix)? {
                    TurnMark::Row { item, .. } => turn_peek(items, *item),
                    TurnMark::Earlier { outline, .. } => {
                        let o = model.outline.get(*outline)?;
                        peek_text(&o.message, Some(o.reply.as_str()).filter(|r| !r.is_empty()))
                    }
                };
                Some((*ix, peek))
            });
        for (ix, mark) in (marks.into_iter().enumerate())
            .skip(shown.start)
            .take(shown.len())
        {
            #[cfg(all(test, feature = "test-support"))]
            crate::items::built::one(&tid, "tick");
            let peek = peeked.as_ref().filter(|(peeked, _)| *peeked == ix);
            let hovered = peek.is_some();
            let is_current = lit.contains(&ix);
            let scroller = scroller.clone();
            let card = peek.map(|(_, (title, reply))| {
                let (title, reply) = (title.clone(), reply.clone());
                v_flex()
                    .absolute()
                    .left(px(if compact { 26. } else { 38. }))
                    .top(px(-24.))
                    .w(px(320.))
                    .gap_1()
                    .px_3()
                    .py_2p5()
                    .rounded(px(12.))
                    .bg(p.elevated)
                    .border_1()
                    .border_color(p.border)
                    .shadow_lg()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.foreground)
                            .truncate()
                            .child(title),
                    )
                    .when(!reply.is_empty(), |d| {
                        d.child(
                            div()
                                .text_sm()
                                .text_color(p.muted_foreground)
                                .line_clamp(3)
                                .child(reply),
                        )
                    })
            });
            rail = rail.child(
                h_flex()
                    .id(SharedString::from(format!("turn-mark-{ix}")))
                    .relative()
                    .w_full()
                    .h(px(spacing))
                    .pl(px(inset))
                    .items_center()
                    .cursor_pointer()
                    // (Not on Tab's way: the messages themselves are.)
                    .says_quietly(format!("To message {}", ix + 1))
                    .child(
                        div()
                            .h(px(2.))
                            .rounded(px(1.))
                            .w(px(if is_current {
                                long
                            } else if hovered {
                                mid
                            } else {
                                short
                            }))
                            .bg(if is_current || hovered {
                                p.foreground.opacity(0.45)
                            } else {
                                p.foreground.opacity(0.14)
                            }),
                    )
                    .children(card)
                    .on_hover(cx.listener({
                        let peek_id = tid.clone();
                        move |this, on: &bool, _, cx| {
                            if *on {
                                this.peek = Some((peek_id.clone(), ix));
                            } else if this.peek.as_ref() == Some(&(peek_id.clone(), ix)) {
                                this.peek = None;
                            }
                            cx.notify();
                        }
                    }))
                    .on_click({
                        let thread = thread.clone();
                        move |_, _, cx| match &mark {
                            TurnMark::Row { row, .. } => {
                                scroller.update(cx, |s, cx| {
                                    s.scroll_to_item(*row, cx);
                                });
                            }
                            // Not here yet: the turns come in until it is,
                            // and it is shown.
                            TurnMark::Earlier { id, .. } => {
                                thread.update(cx, |t, cx| t.reveal(id.clone(), cx));
                            }
                        }
                    }),
            );
        }
        Some(
            v_flex()
                .debug_selector(|| "ticks".into())
                .absolute()
                .left_0()
                .top_0()
                .bottom_0()
                .justify_center()
                .child(rail)
                .into_any_element(),
        )
    }

    /// Put a queued message back in the composer (text and files).
    fn edit_queued(
        &mut self,
        thread_id: &ThreadId,
        id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(q) = self.store.read(cx).queued(thread_id, id, cx)
            && !self.take_back(thread_id, vec![q], window, cx)
        {
            window.play_system_bell();
        }
    }

    /// Put `text` in a thread's composer, ahead of what is typed there.
    fn back_to_composer(
        &mut self,
        thread_id: &ThreadId,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(thread) = self.store.read(cx).threads.get(thread_id).cloned() else {
            return;
        };
        crate::media::offered(&self.store, thread_id, text, cx);
        let composer = self.composer_for(&thread, window, cx);
        let has_keys = self.may_have_keys(thread_id, window, cx);
        composer.update(cx, |c, cx| {
            let current = c.value().to_string();
            let text = if current.trim().is_empty() {
                text.to_owned()
            } else {
                format!("{}\n\n{}", text, current.trim_end())
            };
            let end = text.len();
            c.set_value(text, window, cx);
            c.set_selected_range(end..end, cx);
            if has_keys {
                c.focus(window, cx);
            }
        });
    }

    /// Words typed in a form that went from under the person's hands: they
    /// stand in the chat's composer, after what is there, and with
    /// `has_keys` what is typed next goes there too.
    fn goes_on_in_composer(
        &mut self,
        thread_id: &ThreadId,
        typed: Option<String>,
        has_keys: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if typed.is_none() && !has_keys {
            return;
        }
        let Some(thread) = self.store.read(cx).threads.get(thread_id).cloned() else {
            return;
        };
        let composer = self.composer_for(&thread, window, cx);
        composer.update(cx, |c, cx| {
            if let Some(typed) = &typed {
                let current = c.value().trim_end().to_owned();
                let text = match current.is_empty() {
                    true => typed.clone(),
                    false => format!("{current}\n\n{typed}"),
                };
                let end = text.len();
                c.set_value(text, window, cx);
                c.set_selected_range(end..end, cx);
            }
            if has_keys {
                c.focus(window, cx);
            }
        });
        if has_keys {
            let now = cx.background_executor().now();
            let just_came = self.store.read(cx).requests_just_came.clone();
            just_came.borrow_mut().keys_moved(now);
        }
        if typed.is_some() {
            self.typed.insert(thread_id.clone());
            self.queue_draft_save(thread_id, &composer, cx);
        }
    }

    /// What was typed in a chat comes along when it gets another folder,
    /// ahead of what is there.
    fn take_moved(&mut self, to: &ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        fn join<T>(map: &mut HashMap<ThreadId, Vec<T>>, from: &ThreadId, to: &ThreadId) {
            if let Some(mut moved) = map.remove(from) {
                let there = map.entry(to.clone()).or_default();
                moved.append(there);
                *there = moved;
            }
        }
        // Somebody is here, again or still: what comes for it stays.
        self.went.remove(to);
        let moved = self.store.update(cx, |s, _| {
            let here = s.moved.as_ref().is_some_and(|(_, place)| place == to);
            here.then(|| s.moved.take()).flatten()
        });
        let Some((from, _)) = moved else {
            return;
        };
        // Sent in the meantime: what is typed there now belongs there.
        let begun = (self.store.read(cx).workspace.thread(&from)).is_none_or(|t| t.is_started());
        if begun {
            return;
        }
        join(&mut self.pasted, &from, to);
        join(&mut self.page_notes, &from, to);
        join(&mut self.doc_notes, &from, to);
        join(&mut self.diff_notes, &from, to);
        if let Some(images) = self.attachments.remove(&from) {
            self.add_images(to, images, cx);
        }
        self.typed.remove(&from);
        self.draft_saves.remove(&from);
        self.composer_subs.remove(&from);
        let text = (self.composers.remove(&from)).map(|old| old.read(cx).value().to_string());
        if let Some(text) = text.filter(|t| !t.is_empty()) {
            self.back_to_composer(to, &text, window, cx);
            self.typed.insert(to.clone());
            if let Some(composer) = self.composers.get(to).cloned() {
                self.queue_draft_save(to, &composer, cx);
            }
        }
        if let Some(d) = self.dictation.as_mut().filter(|d| d.thread_id == from) {
            d.thread_id = to.clone();
        }
        self.went.insert(from.clone(), to.clone());
        let shown = self.panel.read(cx).existing_browser(&from, cx);
        let shown = shown.and_then(|view| view.read(cx).tab_id().cloned());
        self.store
            .update(cx, |s, cx| s.moved_over(from, to, shown, cx));
    }

    /// Where files picked in the chat `id` belong once they are read: it may
    /// have moved meanwhile.
    fn place_of(&self, mut id: ThreadId, cx: &App) -> ThreadId {
        let store = self.store.read(cx);
        let begun = |id: &ThreadId| store.workspace.thread(id).is_some_and(|t| t.is_started());
        // It never moves into one that was there before: no circles.
        while let Some(to) = self.went.get(&id).filter(|_| !begun(&id)) {
            id = to.clone();
        }
        id
    }

    /// Messages the daemon didn't take go back where they were typed.
    fn take_unsent(&mut self, thread_id: &ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        let unsent = self
            .store
            .update(cx, |s, _| s.unsent.remove(thread_id))
            .unwrap_or_default();
        for message in unsent {
            if !message.text.is_empty() {
                self.back_to_composer(thread_id, &message.text, window, cx);
                // Listed, and kept, also when nobody is in that chat.
                self.typed.insert(thread_id.clone());
                if let Some(composer) = self.composers.get(thread_id).cloned() {
                    self.queue_draft_save(thread_id, &composer, cx);
                }
            }
            self.add_images(thread_id, message.images, cx);
        }
    }

    /// Chips for large pastes waiting in the composer.
    fn paste_chips(
        &self,
        thread_id: &ThreadId,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        use aere_box::paste;
        let mut chips = Vec::new();
        let mut nth = 0;
        for (ix, text) in (self.pasted.get(thread_id).into_iter().flatten()).enumerate() {
            // Another thread, added as context: its own chip.
            if let Some(thread) = crate::thread_ref::parse(text) {
                chips.push(self.thread_chip(thread_id, ix, &thread, p, cx));
                continue;
            }
            nth += 1;
            let (open_text, tid) = (text.clone(), thread_id.clone());
            let remove = crate::attachments::remove_mark(
                format!("paste-remove-{ix}"),
                p,
                cx.listener(move |this, _, _, cx| this.unfold(&tid, ix, cx)),
            );
            let preview = paste::preview(text);
            let (title, detail) = (paste::title(nth), paste::detail(text));
            let id = format!("paste-{ix}");
            let chip = crate::attachments::chip(id, IconName::FileText, title, detail, p)
                .cursor_pointer()
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(preview.clone()).build(window, cx)
                })
                .on_click(move |_, window, cx| show_pasted(open_text.clone(), window, cx))
                .child(remove);
            chips.push(chip.into_any_element());
        }
        chips
    }

    fn is_running(&self, thread_id: &ThreadId, cx: &gpui_kit::App) -> bool {
        self.store
            .read(cx)
            .threads
            .get(thread_id)
            .and_then(|t| {
                t.read(cx)
                    .model
                    .as_ref()
                    .map(|m| m.running_turn().is_some())
            })
            .unwrap_or(false)
    }

    /// The form of what `thread`'s agent asks, when that is what is shown,
    /// made as it opens; forms whose request closed are dropped.
    fn ask_form_for(
        &mut self,
        thread: &Entity<ThreadState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<crate::ask::AskForm>> {
        let model = thread.read(cx).model.as_ref()?;
        let agent = harness_name(&model.thread.harness);
        let request = crate::ask::first_open(model)
            .filter(|request| crate::ask::is_form(request))
            .cloned();
        // Drop forms whose request is no longer open anywhere.
        let store = self.store.read(cx);
        let mut unsent = Vec::new();
        let mut left = Vec::new();
        self.ask_forms.retain(|id, form| {
            let form = form.read(cx);
            let thread_id = &form.request.thread_id;
            let is_open = store
                .threads
                .get(thread_id)
                .and_then(|t| t.read(cx).model.as_ref())
                .is_some_and(|m| m.open_requests().any(|r| &r.id == id));
            if !is_open && let Some(words) = form.said_in_vain() {
                unsent.push((thread_id.clone(), words));
            }
            if !is_open {
                let (typed, has_keys) = form.unsent(window, cx);
                left.push((thread_id.clone(), typed, has_keys));
            }
            is_open
        });
        // Who typed or answered there goes on with the next one, or in the
        // message box.
        let mut takes_keys = false;
        for (thread_id, typed, has_keys) in left {
            let is_next = has_keys && request.as_ref().is_some_and(|r| r.thread_id == thread_id);
            takes_keys |= is_next;
            self.goes_on_in_composer(&thread_id, typed, has_keys && !is_next, window, cx);
        }
        if !unsent.is_empty() {
            let store = self.store.clone();
            cx.defer(move |cx| {
                store.update(cx, |store, cx| {
                    for (thread_id, words) in unsent {
                        let words = crate::store::Outgoing::new(words, Vec::new());
                        store.give_back(thread_id, words, cx);
                    }
                });
            });
        }
        let request = request?;
        if let Some(form) = self.ask_forms.get(&request.id) {
            return Some(form.clone());
        }
        let store = self.store.clone();
        let id = request.id.clone();
        let composer = self.composers.get(&request.thread_id);
        let has_words = composer.is_some_and(|composer| {
            let composer = composer.read(cx);
            let focus = gpui_kit::Focusable::focus_handle(composer, cx);
            focus.is_focused(window) && !composer.value().is_empty()
        });
        let just_came = store.read(cx).requests_just_came.clone();
        let now = cx.background_executor().now();
        // (Who goes through a list by the keys presses the next one for that list.)
        let lists = [
            sidebar_keys::KEY_CONTEXT,
            crate::project::threads::KEY_CONTEXT,
            crate::project::context_keys::KEY_CONTEXT,
        ];
        let is_in_list = self.is_typing_in(&lists, window);
        let is_busy = has_words || is_in_list || just_came.borrow().is_typing(now);
        let takes_keys = takes_keys || !is_busy;
        let form =
            cx.new(|cx| crate::ask::AskForm::new(request, store, agent, takes_keys, window, cx));
        self.ask_forms.insert(id, form.clone());
        Some(form)
    }

    /// The card of what `thread`'s agent wants to change about its project, when
    /// that is what is shown. It stays while its request is open.
    fn change_card_for(
        &mut self,
        thread: &Entity<ThreadState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<ChangeCard>> {
        let store = self.store.read(cx);
        let is_open = |chat: &ThreadId, id: &loft_protocol::RequestId| {
            let model = store.threads.get(chat).map(|t| t.read(cx).model.as_ref());
            model
                .flatten()
                .is_some_and(|m| m.open_requests().any(|r| r.id == *id))
        };
        let gone = self
            .change_cards
            .extract_if(|id, (chat, _)| !is_open(chat, id));
        let had_keys: Vec<ThreadId> = (gone)
            .filter(|(_, (_, card))| card.read(cx).has_keys(window, cx))
            .map(|(_, (chat, _))| chat)
            .collect();
        // Whoever typed there goes on in the message box.
        for chat in had_keys {
            self.goes_on_in_composer(&chat, None, true, window, cx);
        }
        let model = thread.read(cx).model.as_ref()?;
        let request = crate::ask::first_open(model).filter(|request| request.is_change())?;
        if let Some((_, card)) = self.change_cards.get(&request.id) {
            return Some(card.clone());
        }
        let (request, store) = (request.clone(), self.store.clone());
        let card = cx.new(|cx| ChangeCard::here(&request, store, window, cx));
        (self.change_cards).insert(request.id, (request.thread_id, card.clone()));
        Some(card)
    }

    /// Add Project: the folder browser, or on another computer (whose
    /// folders can't be browsed from here) the ways to add one there.
    pub(crate) fn add_project_here_or_there(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.store.read(cx).is_elsewhere() {
            crate::new_in::open_sources(cx.entity(), &self.store, window, cx);
        } else {
            self.add_project(None, window, cx);
        }
    }

    /// Add Project: the built-in folder browser.
    /// What is typed in the chat `from` goes along to a thread there.
    pub(crate) fn add_project(
        &mut self,
        from: Option<ThreadId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<crate::folder_picker::FolderPicker> {
        use crate::folder_picker::{FolderPicker, FolderPickerEvent};
        use gpui_kit::component::WindowExt as _;
        let store = self.store.clone();
        let picker = cx.new(|cx| FolderPicker::new(store, window, cx));
        let sub = cx.subscribe_in(&picker, window, move |this, _, event, window, cx| {
            window.close_dialog(cx);
            if let FolderPickerEvent::Pick(path) = event {
                let folders = vec![path.to_string_lossy().into_owned()];
                this.new_project(folders, from.clone(), window, cx);
            }
        });
        self._subs.push(sub);
        let focus = picker.read(cx).focus_handle(cx);
        let content = picker.clone();
        window.open_dialog(cx, move |dialog, window, _| {
            let dialog = dialog.centered();
            dialog
                .w(theme::dialog_width(window, 620.))
                .p_0()
                .close_button(false)
                .child(content.clone())
        });
        focus.focus(window, cx);
        picker
    }

    /// Recompute the `/` or `@` completion for the composer's cursor.
    fn refresh_completion(
        &mut self,
        thread_id: &ThreadId,
        composer: &Entity<TextareaState>,
        cx: &mut Context<Self>,
    ) {
        use crate::completion::{Completion, Kind, MAX_ITEMS, trigger};
        let (text, cursor) = {
            let c = composer.read(cx);
            (c.value().to_string(), c.cursor())
        };
        self.completion_seq += 1;
        let Some((kind, token, query)) = trigger(&text, cursor) else {
            if self.completion.take().is_some() {
                cx.notify();
            }
            return;
        };
        let before = self.completion.take().filter(|c| c.kind == kind);
        match kind {
            Kind::Slash => {
                self.completion = self.command_list(thread_id, token, &query, before, cx);
                cx.notify();
            }
            Kind::File => {
                let previous = before.as_ref().and_then(|c| c.selected).unwrap_or(0);
                let scroll = before
                    .as_ref()
                    .map(|c| c.scroll.clone())
                    .unwrap_or_default();
                // (It stays until the answer is there.)
                self.completion = before;
                let Some(client) = self.store.read(cx).client() else {
                    return;
                };
                let seq = self.completion_seq;
                // Other threads by title, listed after the files.
                let threads = self.matching_threads(thread_id, &query, cx);
                let body = loft_protocol::Request::FindFiles {
                    root: loft_protocol::FsRoot::Thread(thread_id.clone()),
                    query,
                    limit: MAX_ITEMS as u32,
                };
                let thread_id = thread_id.clone();
                cx.spawn(async move |this, cx| {
                    let result = client.request(body).await;
                    let _ = this.update(cx, |this, cx| {
                        // A newer keystroke already moved on.
                        if this.completion_seq != seq {
                            return;
                        }
                        let items = match result {
                            Ok(loft_protocol::Response::Paths { paths }) => paths,
                            _ => Vec::new(),
                        };
                        let rows = items.len() + threads.len();
                        let headings = match threads.is_empty() {
                            true => Vec::new(),
                            false => vec![(items.len(), "Threads".to_owned())],
                        };
                        this.completion = (rows > 0).then(|| Completion {
                            thread_id,
                            kind,
                            token,
                            selected: Some(previous.min(rows.saturating_sub(1))),
                            items,
                            info: Vec::new(),
                            threads,
                            headings,
                            scroll,
                        });
                        if let Some(completion) = &this.completion {
                            completion.scroll_to_selected();
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
        }
    }

    /// Replace the token with the chosen completion.
    fn accept_completion(
        &mut self,
        ix: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(mut c) = self.completion.take() else {
            return;
        };
        // (⇥ with none marked fills the first.)
        c.selected = ix.or(c.selected).or(Some(0));
        // A thread: what was typed for it goes, and it waits as a chip.
        if let Some(thread) = c.picked_thread().cloned() {
            if let Some(composer) = self.composers.get(&c.thread_id).cloned() {
                composer.update(cx, |state, cx| {
                    state.set_selected_range(c.token.clone(), cx);
                    state.replace("", window, cx);
                    state.focus(window, cx);
                });
            }
            self.add_thread_ref(&c.thread_id, thread, cx);
            return;
        }
        let (Some(text), Some(composer)) =
            (c.insertion(), self.composers.get(&c.thread_id).cloned())
        else {
            return;
        };
        composer.update(cx, |state, cx| {
            state.set_selected_range(c.token.clone(), cx);
            state.replace(text, window, cx);
            state.focus(window, cx);
        });
        cx.notify();
    }

    /// ⌘V (or Edit ▸ Paste) in a thread's composer. Images become
    /// attachments and big text a chip; other text is left to the textarea.
    ///
    /// In a browser no key gets here (⌘V and Ctrl+V are the browser's own
    /// paste, `browser_paste`), only the context menu's Paste. The clipboard
    /// can only be read asynchronously there, and the textarea's own
    /// fallback read keeps just the text, so the read is ours: it must start
    /// now, inside the click that allowed it.
    fn paste_in_composer(&mut self, id: &ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(item) = cx.read_from_clipboard() {
            if self.take_paste(id, &item, cx) {
                cx.stop_propagation();
            }
            return;
        }
        if !crate::host::IS_WEB {
            return;
        }
        cx.stop_propagation();
        let Some(composer) = self.composers.get(id).cloned() else {
            return;
        };
        let read = cx.read_from_clipboard_async();
        let id = id.clone();
        cx.spawn_in(window, async move |this, cx| {
            let item = match read.await {
                Ok(Some(item)) => item,
                Ok(None) => return,
                Err(err) => {
                    tracing::warn!("couldn't read the clipboard to paste: {err}");
                    return;
                }
            };
            this.update_here(cx, |this, window, cx| {
                if this.take_paste(&id, &item, cx) {
                    return;
                }
                let Some(text) = item.text().filter(|t| !t.is_empty()) else {
                    return;
                };
                // As the textarea's own paste: not into a composer left
                // while the browser asked for permission.
                composer.update(cx, |c, cx| {
                    if gpui_kit::Focusable::focus_handle(c, cx).is_focused(window) {
                        c.replace(text, window, cx);
                    }
                });
            })
            .ok();
        })
        .detach();
    }

    /// Takes a paste the textarea shouldn't get: images (attached) or a big
    /// block of text (a chip). Whether it did.
    fn take_paste(
        &mut self,
        id: &ThreadId,
        item: &gpui_kit::ClipboardItem,
        cx: &mut Context<Self>,
    ) -> bool {
        // Files copied in the file manager.
        if !self.store.read(cx).is_elsewhere() {
            let files = item.entries().iter().filter_map(|entry| match entry {
                gpui_kit::ClipboardEntry::ExternalPaths(paths) => Some(paths.paths()),
                _ => None,
            });
            let files: Vec<_> = files.flatten().cloned().collect();
            if !files.is_empty() {
                self.attach_paths(id.clone(), files, cx);
                return true;
            }
        }
        // Words before their picture: a spreadsheet's cells come as both.
        let text = item.text().filter(|text| !text.trim().is_empty());
        let Some(text) = text else {
            let images = crate::attachments::from_clipboard(item);
            let has_images = !images.is_empty();
            if has_images {
                self.add_images(id, images, cx);
            }
            return has_images;
        };
        let current = (self.composers.get(id)).map(|c| c.read(cx).value().to_string());
        let folds = aere_box::paste::folds(&text, &current.unwrap_or_default());
        if folds {
            // A chip, not a wall of text.
            self.fold_pasted(id, text, cx);
        }
        folds
    }

    fn add_images(
        &mut self,
        thread_id: &ThreadId,
        images: Vec<crate::attachments::PendingImage>,
        cx: &mut Context<Self>,
    ) {
        let list = self.attachments.entry(thread_id.clone()).or_default();
        let room = crate::attachments::MAX_IMAGES.saturating_sub(list.len());
        let dropped = images.len().saturating_sub(room);
        list.extend(images.into_iter().take(room));
        if dropped > 0 {
            self.store.update(cx, |s, cx| {
                s.toast_error(crate::attachments::TOO_MANY.to_owned(), cx);
            });
        }
        cx.notify();
    }

    /// What is in a chat's message box.
    #[cfg(all(test, feature = "test-support"))]
    pub(crate) fn written(&self, thread: &ThreadId, cx: &App) -> String {
        self.composers[thread].read(cx).value().to_string()
    }

    /// Files were dropped on a chat.
    fn cue_swallows(&mut self, thread: &ThreadId, cx: &mut Context<Self>) {
        // (He stands in the one that has the focus.)
        if self.store.read(cx).selected.as_ref() == Some(thread) {
            self.cue.update(cx, |cue, cx| cue.swallowed(cx));
        }
    }

    /// Attach dropped or picked files (images, PDFs, videos, any file), read off-thread.
    fn attach_paths(
        &mut self,
        thread_id: ThreadId,
        paths: Vec<std::path::PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let allow_local_paths = !self.store.read(cx).is_elsewhere();
        let room = self.room_for_files(&thread_id);
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(
                    async move { crate::attachments::read_paths(&paths, allow_local_paths, room) },
                )
                .await;
            let _ = this.update(cx, |this, cx| {
                if !result.attached.is_empty() {
                    let thread_id = this.place_of(thread_id, cx);
                    this.add_images(&thread_id, result.attached, cx);
                }
                if let Some(msg) = crate::attachments::skipped_message(&result.skipped) {
                    this.store.update(cx, |s, cx| s.toast_error(msg, cx));
                }
            });
        })
        .detach();
    }

    /// The + menu's Files and Images.
    fn pick_files(&mut self, thread_id: ThreadId, photos_only: bool, cx: &mut Context<Self>) {
        #[cfg(target_arch = "wasm32")]
        {
            cx.spawn(async move |this, cx| {
                let result = crate::attachments::pick_images_web(photos_only).await;
                let _ = this.update(cx, |this, cx| {
                    if !result.attached.is_empty() {
                        let thread_id = this.place_of(thread_id, cx);
                        this.add_images(&thread_id, result.attached, cx);
                    }
                    if let Some(msg) = crate::attachments::skipped_message(&result.skipped) {
                        this.store.update(cx, |s, cx| s.toast_error(msg, cx));
                    }
                });
            })
            .detach();
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let rx = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
                files: true,
                directories: false,
                multiple: true,
                prompt: Some("Attach".into()),
            });
            cx.spawn(async move |this, cx| {
                if let Ok(Ok(Some(mut paths))) = rx.await {
                    // (The system's own window can't be told to show only pictures.)
                    let picked = paths.len();
                    if photos_only {
                        paths.retain(|p| crate::attachments::format_for_path(p).is_some());
                    }
                    let is_other = paths.len() < picked;
                    let _ = this.update(cx, |this, cx| {
                        if is_other {
                            this.store.update(cx, |s, cx| {
                                s.toast_error(crate::attachments::ONLY_IMAGES.to_owned(), cx)
                            });
                        }
                        this.attach_paths(thread_id, paths, cx)
                    });
                }
            })
            .detach();
        }
    }

    pub(crate) fn new_thread(
        &mut self,
        project: Option<ProjectId>,
        from: Option<ThreadId>,
        cx: &mut Context<Self>,
    ) {
        if project.is_none() && self.begins_there(cx) {
            return;
        }
        let store = self.store.read(cx);
        let project = project
            .or_else(|| {
                let selected = store.selected.as_ref()?;
                store
                    .workspace
                    .thread(selected)
                    .map(|t| t.project_id.clone())
            })
            .or_else(|| {
                let mut open = store.workspace.projects.iter().filter(|p| !p.is_archived);
                open.next().map(|p| p.id.clone())
            });
        let away = (project.as_ref()).and_then(|id| store.project(id).filter(|p| p.is_archived));
        if let Some(away) = away {
            let words = format!("{} is archived. Unarchive it to start a thread.", away.name);
            self.store.update(cx, |s, cx| s.fail(words, cx));
            return;
        }
        match project {
            Some(id) => self.store.update(cx, |s, cx| s.new_thread(id, from, cx)),
            // No window here: open the folder browser on the next render.
            None => {
                self.pending_add_project = true;
                cx.notify();
            }
        }
    }

    /// How many columns, and panes per column, fit the pane area.
    fn pane_room(&self) -> (usize, usize) {
        let (w, h) = self.pane_room.get();
        if w <= 0. {
            return (4, 2);
        }
        // From the whole conversation area, not the panes' own width: that
        // depends on how many there are (see `pane_cols`).
        let room = self.details_room.get();
        let cols = if room > 0. {
            let docked = self.details_open && self.can_dock() && !self.sides.on_project;
            pane_cols(room, if docked { DOCK_WIDTH } else { 0. })
        } else {
            pane_cols(w, 0.)
        };
        let rows = ((h / PANE_MIN_H).floor() as usize).clamp(1, 3);
        (cols, rows)
    }

    /// The window's threads: columns side by side, each a stack of panes,
    /// with dividers to drag. Drop a thread (from the sidebar, or a pane's
    /// title bar) on a pane's left or right edge for a new column, its top
    /// or bottom to stack it there, or its middle to swap.
    fn render_panes(
        &mut self,
        focused: Entity<ThreadState>,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let focused_id = focused.read(cx).id.clone();
        let (max_cols, max_rows) = self.pane_room();
        let layout: Vec<Vec<ThreadId>> = self.store.update(cx, |s, _| {
            s.max_cols = max_cols;
            s.max_rows = max_rows;
            if s.pane_at(&focused_id).is_none() {
                s.layout.push(vec![focused_id.clone()]);
            }
            // The focused pane is always one that fits.
            if let Some((c, r)) = s.pane_at(&focused_id) {
                if c >= max_cols {
                    s.layout.swap(c, max_cols - 1);
                }
                let c = c.min(max_cols - 1);
                if r >= max_rows {
                    s.layout[c].swap(r, max_rows - 1);
                }
            }
            s.layout
                .iter()
                .take(max_cols)
                .map(|col| col.iter().take(max_rows).cloned().collect())
                .collect()
        });
        let total: usize = layout.iter().map(Vec::len).sum();
        let multi = total > 1;
        // One conversation spans the width (its scrollbar at the edge) with
        // the card over its margin; several make room for it as a column.
        // The conversation moves aside only as far as it must: where the
        // empty margin beside the centred column already holds the card, it
        // stays put.
        self.details_float = !multi;
        self.details_inset = if multi {
            0.
        } else {
            let card = DOCK_WIDTH * self.details_amount;
            let room = self.details_room.get();
            let content = crate::chat_zoom::palette(p, cx).content_width;
            details_inset(card, f32::from(content), room)
        };
        let dragging = cx.has_active_drag();
        // Resizing keeps while the arrangement stays; a new one starts even.
        let shape: String = layout
            .iter()
            .map(|col| {
                col.iter()
                    .map(|t| t.as_str().get(..8).unwrap_or(""))
                    .collect::<Vec<_>>()
                    .join("+")
            })
            .collect::<Vec<_>>()
            .join("|");
        let mut columns = h_resizable(SharedString::from(format!("panes-{shape}")));
        for (c, col) in layout.iter().enumerate() {
            let mut stack = v_resizable(SharedString::from(format!("pane-col-{c}-{shape}")));
            for (r, id) in col.iter().enumerate() {
                let thread = self.store.update(cx, |s, cx| s.ensure_thread(id, cx));
                let pane = self.render_pane(
                    &thread,
                    (c, r),
                    id == &focused_id,
                    multi,
                    dragging,
                    p,
                    window,
                    cx,
                );
                stack = stack.child(
                    resizable_panel()
                        .size_range(px(PANE_MIN_H * 0.6)..px(10_000.))
                        .child(pane),
                );
            }
            columns = columns.child(
                resizable_panel()
                    .size_range(px(PANE_MIN_W * 0.7)..px(10_000.))
                    .child(stack),
            );
        }
        let room = self.pane_room.clone();
        div()
            .size_full()
            .relative()
            .child(if multi {
                columns.into_any_element()
            } else {
                // One pane: no dividers.
                let thread = self
                    .store
                    .update(cx, |s, cx| s.ensure_thread(&focused_id, cx));
                self.render_pane(&thread, (0, 0), true, false, dragging, p, window, cx)
            })
            .child(
                gpui_kit::canvas(
                    move |bounds, window, _| {
                        let size = (f32::from(bounds.size.width), f32::from(bounds.size.height));
                        if room.get() != size {
                            room.set(size);
                            window.refresh();
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .into_any_element()
    }

    /// One pane: its title bar (when there are several), the thread, and,
    /// while a thread is dragged, where it can land.
    #[allow(clippy::too_many_arguments)]
    fn render_pane(
        &mut self,
        thread: &Entity<ThreadState>,
        at: (usize, usize),
        is_focused: bool,
        multi: bool,
        dragging: bool,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = thread.read(cx).id.clone();
        // (The keys and what hangs on them may be for the thread beside.)
        let store = self.store.read(cx);
        self.rendering_focused = is_focused && store.active_thread() == store.selected.as_ref();
        let body = self.render_thread(thread.clone(), p, window, cx);
        self.rendering_focused = true;
        let header = multi.then(|| self.pane_header(thread, at.0 * 10 + at.1, is_focused, p, cx));
        let overlay = dragging.then(|| self.pane_drop_zones(at, p, cx));
        let store = self.store.clone();
        let focus_id = id.clone();
        v_flex()
            .id(SharedString::from(format!("pane-{}", id.as_str())))
            .debug_selector(|| format!("pane {}", id.as_str()))
            .size_full()
            .relative()
            // Clicking anywhere in a pane focuses it.
            .capture_any_mouse_down(cx.listener(move |this, _, _, cx| {
                let id = focus_id.clone();
                this.sides.is_pressed = multi && !theme::extras(cx);
                store.update(cx, |s, cx| {
                    s.set_beside_active(false, cx);
                    if s.selected.as_ref() != Some(&id) {
                        s.select_thread(id, cx);
                    }
                });
            }))
            .children(header)
            .child(div().flex_1().min_h_0().flex().flex_col().child(body))
            .children(overlay)
            .into_any_element()
    }

    /// A pane's title bar: agent, title, close; drag it to move the pane.
    fn pane_header(
        &self,
        thread: &Entity<ThreadState>,
        ix: usize,
        focused: bool,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = thread.read(cx);
        let store = self.store.read(cx);
        let (title, mark, running) = match state.model.as_ref() {
            Some(m) => (
                store.title_of(&m.thread),
                mark_of(&m.thread, store, 13., p),
                m.running_turn().is_some(),
            ),
            None => (
                "Loading…".to_owned(),
                crate::brand::agent_logo("", px(13.), p),
                false,
            ),
        };
        let id = state.id.clone();
        let drag = DraggedThread {
            id: id.clone(),
            title: title.clone(),
        };
        let store = self.store.clone();
        h_flex()
            .id(SharedString::from(format!("pane-head-{ix}")))
            .group("pane-head")
            .h(px(34.))
            .flex_shrink_0()
            .px_3()
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(p.border)
            .text_sm()
            .cursor_grab()
            .when(focused, |d| d.bg(p.background).text_color(p.foreground))
            .when(!focused, |d| d.bg(p.sidebar).text_color(p.muted_foreground))
            .child(mark)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .when(focused, |d| d.font_weight(FontWeight::MEDIUM))
                    .child(title),
            )
            .when(running, |d| {
                d.child(Spinner::new().xsmall().color(p.accent))
            })
            .child(
                div()
                    .id(SharedString::from(format!("pane-close-{ix}")))
                    .flex_none()
                    .p(px(3.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .text_color(p.muted_foreground)
                    .when(!focused, |d| crate::reader::under_pointer(d, "pane-head"))
                    .hover(|d| d.bg(p.hover).text_color(p.foreground))
                    .child(Icon::new(IconName::X).xsmall())
                    .claims_press()
                    .says("Close this pane")
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        let id = id.clone();
                        store.update(cx, |s, cx| s.close_pane(&id, cx));
                    }),
            )
            .on_drag(drag, |d, _, _, cx| cx.new(|_| d.clone()))
            .into_any_element()
    }

    /// While a thread is dragged: where it can land on the pane at `at`.
    fn pane_drop_zones(
        &self,
        at: (usize, usize),
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use crate::store::DropZone;
        let accent = p.accent;
        let zone = |zone: DropZone, label: &'static str, cx: &mut Context<Self>| {
            div()
                .id(SharedString::from(format!(
                    "drop-{zone:?}-{}-{}",
                    at.0, at.1
                )))
                .flex()
                .items_center()
                .justify_center()
                .text_xs()
                .text_color(gpui_kit::transparent_black())
                .drag_over::<DraggedThread>(move |s, _, _, _| {
                    s.bg(accent.opacity(0.16))
                        .border_2()
                        .border_color(accent.opacity(0.7))
                        .text_color(accent)
                })
                .child(label)
                .on_drop(cx.listener(move |this, d: &DraggedThread, _, cx| {
                    let id = d.id.clone();
                    this.store
                        .update(cx, |s, cx| s.place_pane(id, at, zone, MAX_PANES, cx));
                }))
        };
        // Edges for placing, the middle for swapping.
        h_flex()
            .absolute()
            .inset_0()
            .child(
                zone(DropZone::Left, "Place left", cx)
                    .h_full()
                    .w(gpui_kit::relative(0.22)),
            )
            .child(
                v_flex()
                    .flex_1()
                    .h_full()
                    .child(
                        zone(DropZone::Top, "Stack above", cx)
                            .w_full()
                            .h(gpui_kit::relative(0.25)),
                    )
                    .child(zone(DropZone::Center, "Swap in", cx).w_full().flex_1())
                    .child(
                        zone(DropZone::Bottom, "Stack below", cx)
                            .w_full()
                            .h(gpui_kit::relative(0.25)),
                    ),
            )
            .child(
                zone(DropZone::Right, "Place right", cx)
                    .h_full()
                    .w(gpui_kit::relative(0.22)),
            )
            .into_any_element()
    }

    /// A new thread in a pane of its own (⌘T).
    pub(crate) fn new_pane(&mut self, cx: &mut Context<Self>) {
        if self.store.read(cx).other_machines.open().is_none() {
            self.store.update(cx, |s, _| s.expect_new_pane());
        }
        self.new_thread(None, None, cx);
    }

    pub(crate) fn interrupt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.store.read(cx).active_thread().cloned();
        if let Some(id) = id.filter(|id| self.can_stop(id, cx)) {
            self.stop(&id, window, cx);
        }
    }

    pub(crate) fn open_settings(&mut self, cx: &mut Context<Self>) {
        let path = self.store.read(cx).paths().config_file();
        // A starting config to edit by hand (the desktop app's own disk).
        if !crate::host::IS_WEB && !path.exists() {
            let _ = std::fs::write(&path, SETTINGS_TEMPLATE);
        }
        crate::settings::open(self.store.clone(), None, cx);
    }

    // -- sidebar ------------------------------------------------------------

    /// Rename a thread in place: its sidebar title becomes a field (Enter
    /// or clicking away saves, Esc cancels).
    pub(crate) fn start_rename(
        &mut self,
        id: ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A coordinator is called what its project is.
        let thread = self.store.read(cx).workspace.thread(&id);
        let Some(thread) = thread.filter(|t| !t.is_coordinator()) else {
            return;
        };
        let title = thread.title.clone();
        // It may be far down.
        self.reveals = Some(id.clone());
        self.rename_in_place(Named::Chat(id), title, window, cx);
    }

    /// The same for a project, in its row.
    pub(crate) fn start_project_rename(
        &mut self,
        id: ProjectId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut projects = self.store.read(cx).workspace.projects.iter();
        if let Some(name) = projects.find(|p| p.id == id).map(|p| p.name.clone()) {
            self.rename_in_place(Named::Project(id), name, window, cx);
        }
    }

    fn rename_in_place(
        &mut self,
        id: Named,
        title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.renaming.as_ref().is_some_and(|(r, _, _)| *r == id) {
            return;
        }
        // (One that was begun elsewhere is kept.)
        self.finish_rename(true, cx);
        self.sidebar_open = true;
        let input = cx.new(|cx| {
            let mut s = InputState::new(window, cx);
            s.set_value(title.clone(), window, cx);
            s
        });
        let end = title.len();
        input.update(cx, |s, cx| {
            s.focus(window, cx);
            s.set_selected_range(0..end, cx);
        });
        let sub = cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
            InputEvent::PressEnter { .. } => this.ends_side_rename(true, window, cx),
            InputEvent::Blur => this.finish_rename(true, cx),
            _ => {}
        });
        self.renaming = Some((id.clone(), input, sub));
        // A menu that just closed hands focus back to where it opened from;
        // take it again once that's done.
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(60))
                .await;
            let _ = this.update_here(cx, |this, window, cx| {
                if let Some((r, input, _)) = &this.renaming
                    && *r == id
                    && !gpui_kit::Focusable::focus_handle(input.read(cx), cx).is_focused(window)
                {
                    let end = input.read(cx).value().len();
                    input.update(cx, |s, cx| {
                        s.focus(window, cx);
                        s.set_selected_range(0..end, cx);
                    });
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Whether a chat stands in the window: one of this machine or another's, not a page over it.
    pub(crate) fn has_chat_in_view(&self, cx: &App) -> bool {
        let store = self.store.read(cx);
        let is_covered = store.has_page();
        self.first_start.is_none()
            && !is_covered
            && (store.selected.is_some() || store.place_shown().is_some())
    }

    /// End an in-place rename, saving the new title or not.
    fn finish_rename(&mut self, save: bool, cx: &mut Context<Self>) {
        self.side_keys.renamed();
        let Some((id, input, _sub)) = self.renaming.take() else {
            return;
        };
        let title = input.read(cx).value().trim().to_owned();
        if save && !title.is_empty() {
            self.store.update(cx, |s, cx| match id {
                Named::Chat(id) => {
                    if s.workspace.thread(&id).is_some_and(|t| t.title != title) {
                        s.rename_thread(id, title, cx);
                    }
                }
                Named::Project(id) => {
                    let mut projects = s.workspace.projects.iter();
                    if projects.any(|p| p.id == id && p.name != title) {
                        s.rename_project(id, title, cx);
                    }
                }
            });
        }
        cx.notify();
    }

    /// Shift-click: pick the threads from the last one clicked (or the open
    /// one) to `id`, as the sidebar lists them.
    fn select_range(&mut self, id: ThreadId, cx: &mut Context<Self>) {
        let from = self
            .anchor
            .clone()
            .or_else(|| self.store.read(cx).selected.clone());
        let rows = self.side_order(cx);
        let at = |t: &ThreadId| rows.iter().position(|r| r == t);
        self.multi = match (from.as_ref().and_then(at), at(&id)) {
            (Some(a), Some(b)) => rows[a.min(b)..=a.max(b)].to_vec(),
            _ => vec![id.clone()],
        };
        // A project keeps its own chat: nothing that is done with several goes for it.
        let store = self.store.read(cx);
        self.multi.retain(|id| {
            let thread = store.workspace.thread(id);
            !thread.is_some_and(|t| t.is_coordinator())
        });
        if self.anchor.is_none() {
            self.anchor = from;
        }
        cx.notify();
    }

    /// From now on a press on a row picks it too, until Esc.
    pub(crate) fn picks_several(&mut self, cx: &mut Context<Self>) {
        (self.sidebar_open, self.is_picking) = (true, true);
        self.multi.clear();
        self.anchor = None;
        let store = self.store.read(cx);
        self.picked_beside = store.selected.clone();
        // (A project's thread has no row there: nothing is picked that can't be seen.)
        let open = store.active_thread().cloned();
        if let Some(open) = open.filter(|open| self.side_order(cx).contains(open)) {
            self.picks_row(open, cx);
        }
        // Nothing on the screen says so by itself.
        let message = "Click the chats you want, then right-click one of them.".to_owned();
        self.store.update(cx, |_, cx| {
            cx.emit(StoreEvent::Notify {
                message,
                error: false,
            })
        });
        cx.notify();
    }

    /// Among those that are picked, or not any more.
    fn picks_row(&mut self, id: ThreadId, cx: &mut Context<Self>) {
        // A project keeps its own chat: nothing that is done with several goes for it.
        let store = self.store.read(cx);
        if store
            .workspace
            .thread(&id)
            .is_none_or(|t| t.is_coordinator())
        {
            return;
        }
        match self.multi.iter().position(|picked| *picked == id) {
            Some(at) => {
                self.multi.remove(at);
                self.is_picking &= !self.multi.is_empty();
            }
            None => self.multi.push(id),
        }
        cx.notify();
    }

    pub(crate) fn ends_picking(&mut self) {
        self.is_picking = false;
        self.multi.clear();
    }

    /// Look for the sidebar query in every thread's messages (after a
    /// short pause in typing).
    fn search_messages(&mut self, cx: &mut Context<Self>) {
        self.search_seq += 1;
        let seq = self.search_seq;
        let query = self.query.clone();
        if query.is_empty() {
            self.search_hits.clear();
            return;
        }
        let Some(client) = self.store.read(cx).client() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(140))
                .await;
            if this
                .update(cx, |this, _| this.search_seq != seq)
                .unwrap_or(true)
            {
                return;
            }
            let result = client
                .request(loft_protocol::Request::SearchThreads { query, limit: 200 })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.search_seq != seq {
                    return;
                }
                this.search_hits = match result {
                    Ok(loft_protocol::Response::SearchHits { hits }) => {
                        hits.into_iter().map(|h| (h.thread_id.clone(), h)).collect()
                    }
                    _ => HashMap::new(),
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// Does the sidebar search match this thread: its title, project,
    /// agent, branch or (from the core) its messages.
    fn search_matches(&self, t: &loft_protocol::Thread, project: &str) -> bool {
        let q = &self.query;
        q.is_empty()
            || t.title.to_lowercase().contains(q)
            || project.to_lowercase().contains(q)
            || harness_name(&t.harness).to_lowercase().contains(q)
            || t.workspace
                .branch()
                .is_some_and(|b| b.to_lowercase().contains(q))
            || self.search_hits.contains_key(&t.id)
    }

    pub fn open_inbox(&mut self, cx: &mut Context<Self>) {
        self.store.update(cx, |s, cx| {
            s.leave_page();
            s.inbox_open = true;
            cx.notify();
        });
        cx.notify();
    }

    pub(crate) fn open_automations(&mut self, cx: &mut Context<Self>) {
        self.store.update(cx, |s, cx| {
            s.leave_page();
            s.automations_open = true;
            cx.notify();
        });
        cx.notify();
    }

    pub fn open_board(&mut self, cx: &mut Context<Self>) {
        self.store.update(cx, |s, cx| {
            s.leave_page();
            s.board_open = true;
            cx.notify();
        });
        cx.notify();
    }

    pub fn open_btw(
        &mut self,
        initial_question: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tid) = self.store.read(cx).selected.clone() else {
            return;
        };
        self.open_panel();
        self.panel
            .update(cx, |p, cx| p.open_btw(&tid, initial_question, window, cx));
        cx.notify();
    }

    /// A command typed in the thread beside a project's chat, whose answer comes in the side panel, is answered on the thread's own page.
    pub(crate) fn show_page_of(&mut self, thread: &ThreadId, cx: &mut Context<Self>) {
        if self.store.read(cx).thread_beside() == Some(thread) {
            let id = thread.clone();
            self.store.update(cx, |s, cx| s.select_thread(id, cx));
            self.sync_sides(cx);
        }
    }

    pub fn run_verify(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tid) = self.store.read(cx).selected.clone() else {
            return;
        };
        self.open_panel();
        self.panel
            .update(cx, |p, cx| p.run_verify(&tid, window, cx));
        cx.notify();
    }

    pub fn open_context_inspector(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let active = self.active_project(cx);
        let project_id = active.as_ref().map(|(id, _)| id.clone());
        let project_name = active.map(|(_, name)| name);
        let thread_id = self.store.read(cx).active_thread().cloned();
        crate::context_inspector::open(
            self.store.clone(),
            project_id,
            project_name,
            thread_id,
            window,
            cx,
        );
    }

    /// Resolve the active project (from selected thread, or first non-chat project).
    fn active_project(&self, cx: &gpui_kit::App) -> Option<(ProjectId, String)> {
        let store = self.store.read(cx);
        let pid = store
            .selected
            .as_ref()
            .and_then(|id| store.workspace.thread(id))
            .map(|t| t.project_id.clone())
            .or_else(|| {
                store
                    .workspace
                    .projects
                    .iter()
                    .find(|p| !store.is_chats(p))
                    .map(|p| p.id.clone())
            })?;
        let project = store.workspace.projects.iter().find(|p| p.id == pid)?;
        if store.is_chats(project) {
            return None;
        }
        Some((project.id.clone(), project.name.clone()))
    }

    pub fn open_issue_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((pid, name)) = self.active_project(cx) {
            crate::issue_picker::open(self.store.clone(), pid, name, window, cx);
        }
    }

    pub fn open_prompt_library(
        &mut self,
        save_current_draft: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let project_id = self.active_project(cx).map(|(id, _)| id);
        let thread_id = self.store.read(cx).active_thread().cloned();
        let draft = if save_current_draft {
            thread_id
                .as_ref()
                .and_then(|id| self.composers.get(id))
                .map(|c| c.read(cx).value().trim().to_owned())
                .filter(|s| !s.is_empty())
        } else {
            None
        };
        let view = cx.entity().downgrade();
        crate::prompt_library::open(
            self.store.clone(),
            project_id,
            draft,
            move |body, window, cx| {
                let _ = view.update(cx, |this, cx| {
                    if let Some(tid) = this.store.read(cx).active_thread().cloned()
                        && let Some(thread) = this.store.read(cx).threads.get(&tid).cloned()
                    {
                        let composer = this.composer_for(&thread, window, cx);
                        composer.update(cx, |c, cx| {
                            let existing = c.value().to_string();
                            let next = if existing.trim().is_empty() {
                                body.clone()
                            } else {
                                format!("{}\n\n{}", existing.trim_end(), body)
                            };
                            c.set_value(next, window, cx);
                            c.focus(window, cx);
                        });
                        cx.notify();
                    }
                });
            },
            window,
            cx,
        );
    }

    pub fn open_pr_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tid) = self.store.read(cx).active_thread().cloned() else {
            return;
        };
        let pr = self
            .store
            .read(cx)
            .workspace
            .thread(&tid)
            .and_then(|t| t.pull_request.clone());
        crate::pull_request::open_dialog(self.store.clone(), tid, pr, window, cx);
    }

    // -- main pane ----------------------------------------------------------

    /// Where the thread works. Click it for the thread's details.
    fn place_chip(
        &self,
        thread: &loft_protocol::Thread,
        narrow: bool,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (icon, label) = place_of(thread, self.store.read(cx));
        let measure = self.details_anchor.clone();
        let on = self.details_open && self.can_dock() || crate::details::is_over(cx);
        div()
            .relative()
            .flex_shrink(1.)
            .min_w(px(28.))
            .child(
                h_flex()
                    .id("hdr-details")
                    .debug_selector(|| "place and details".into())
                    .min_w_0()
                    .h(px(28.))
                    .px(px(7.))
                    .gap(px(6.))
                    .items_center()
                    .rounded(px(8.))
                    .text_sm()
                    .text_color(p.muted_foreground)
                    .when(on, |d| d.bg(p.selected))
                    .cursor_pointer()
                    .hover(|d| d.bg(p.hover).text_color(p.foreground))
                    .child(Icon::new(icon).small())
                    .children(
                        label
                            .filter(|_| !narrow)
                            .map(|label| div().min_w_0().max_w(px(260.)).truncate().child(label)),
                    )
                    .claims_press()
                    .unfolds("Details", on)
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_details(window, cx))),
            )
            .child(
                gpui_kit::canvas(
                    move |bounds, _, _| measure.set(Some(bounds)),
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .into_any_element()
    }

    /// The other chats that need the person.
    /// What is told by itself of the open chat and of the others, on every page of the window.
    fn told(&mut self, window: &Window, cx: &App) -> Option<impl IntoElement + use<>> {
        if !crate::reader::is_on(window) {
            return None;
        }
        let waiting = self.waiting_chats(cx);
        let store = self.store.read(cx);
        let open = store.selected.as_ref();
        let model = open.and_then(|id| store.threads.get(id)?.read(cx).model.as_ref());
        Some(self.news.told(open, model, waiting))
    }

    /// The chats that wait for the person, the open one too, with their titles.
    fn waiting_chats(&self, cx: &App) -> Vec<(ThreadId, String)> {
        let store = self.store.read(cx);
        let plain = store.chats_projects();
        let waiting = (store.workspace.threads.iter())
            .filter(|t| side_lists::needs_the_person(t, plain.contains(&t.project_id)));
        waiting.map(|t| (t.id.clone(), store.title_of(t))).collect()
    }

    /// With the sidebar away: how many other threads wait for an answer.
    /// Click it for the first of them.
    fn others_waiting(&self, p: &Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let store = self.store.read(cx);
        let plain = store.chats_projects();
        let mut waiting = store
            .workspace
            .threads
            .iter()
            .filter(|t| Some(&t.id) != store.selected.as_ref())
            .filter(|t| side_lists::needs_the_person(t, plain.contains(&t.project_id)));
        let first = waiting.next()?.id.clone();
        let count = 1 + waiting.count();
        Some(
            h_flex()
                .id("others-waiting")
                .flex_none()
                .gap(px(6.))
                .h(px(28.))
                .px(px(6.))
                .items_center()
                .rounded(px(8.))
                .cursor_pointer()
                .hover(|d| d.bg(p.hover))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.red)
                .child(ink::needs_you(p))
                .child(count.to_string())
                .claims_press()
                .says(side_rows::needs_you(count))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let id = first.clone();
                    this.store.update(cx, |s, cx| s.select_thread(id, cx));
                }))
                .into_any_element(),
        )
    }

    /// What the window's upper right corner takes of the strip that ends there ([`Self::corner`]).
    fn corner_width(&self, cx: &App) -> f32 {
        let button = if self.has_panel(cx) { 44. } else { 12. };
        button + crate::title_bar::CONTROLS_WIDTH
    }

    /// The window's upper right corner, over whatever strip ends there:
    /// the side panel's button, and room for the window's where we draw
    /// them (they stand in the frame's corner, which a thrown pointer hits).
    fn corner(&self, has_thread: bool, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        h_flex()
            .absolute()
            .top_0()
            .right_0()
            .h(px(HEADER_HEIGHT))
            .items_center()
            .when(has_thread && self.has_panel(cx), |d| {
                d.child(div().occlude().pr(px(10.)).child(toggle_button(
                    "hdr-panel",
                    "Side panel",
                    IconName::PanelRight,
                    self.sides.is_out(),
                    p,
                    cx.listener(|this, _, window, cx| {
                        this.toggle_panel(window, cx);
                        cx.notify();
                    }),
                )))
            })
            .into_any_element()
    }

    /// "Forked from …" marker above a fork's timeline (ADR-0011).
    fn fork_bar(
        &self,
        parent: loft_protocol::ThreadParent,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let store = self.store.read(cx);
        let title = store
            .workspace
            .thread(&parent.thread_id)
            .map(|t| store.title_of(t));
        // The thread it came from may have been deleted since: say so, and
        // don't offer to open it.
        let exists = title.is_some();
        let from = match title {
            Some(title) => format!("“{title}”"),
            None => "a deleted thread".into(),
        };
        let spawned = parent.kind == loft_protocol::ForkKind::Spawned;
        let how = match parent.kind {
            loft_protocol::ForkKind::Native => "full context",
            loft_protocol::ForkKind::Handoff => "handoff",
            loft_protocol::ForkKind::Spawned => "by its agent",
        };
        let id = parent.thread_id.clone();
        h_flex()
            .justify_center()
            .py_1p5()
            .child(
                h_flex()
                    .id("fork-bar")
                    .gap_1p5()
                    .items_center()
                    .px_2p5()
                    .py_1()
                    .rounded(px(999.))
                    .border_1()
                    .border_color(p.border)
                    .text_xs()
                    .text_color(p.muted_foreground)
                    .child(
                        Icon::new(if spawned {
                            IconName::Bot
                        } else {
                            IconName::GitFork
                        })
                        .xsmall(),
                    )
                    .child(div().max_w(px(420.)).truncate().child(if spawned {
                        format!("Started from {from}")
                    } else {
                        format!("Forked from {from}")
                    }))
                    .child(
                        div()
                            .text_color(p.faint_foreground)
                            .child(format!("· {how}")),
                    )
                    .when(exists, |d| {
                        let name = if spawned { "Started" } else { "Forked" };
                        d.cursor_pointer()
                            .says(format!("{name} from {from}"))
                            .hover(|d| d.text_color(p.foreground).bg(p.hover))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let id = id.clone();
                                this.store.update(cx, |s, cx| s.select_thread(id, cx));
                            }))
                    }),
            )
            .into_any_element()
    }

    /// The same chat in the panel beside a project's page, as wide as that is.
    pub(crate) fn render_thread_beside(
        &mut self,
        thread: Entity<ThreadState>,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_active = self.store.read(cx).active_thread() == Some(&thread.read(cx).id);
        let main = (self.details_inset, self.last_column);
        (self.details_inset, self.last_column) = (0., self.sides.width.get());
        (self.rendering_beside, self.rendering_focused) = (true, is_active);
        let chat = self.render_thread(thread, p, window, cx);
        (self.rendering_beside, self.rendering_focused) = (false, true);
        (self.details_inset, self.last_column) = main;
        chat
    }

    fn render_thread(
        &mut self,
        thread: Entity<ThreadState>,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.look_at_antigravity(&thread, cx);
        // What is said in it, and its column, are as large as the person has the chats.
        let zoom = crate::chat_zoom::of(cx);
        let large = crate::chat_zoom::palette(p, cx);
        thread.update(cx, |t, cx| t.drawn_at(zoom, cx));
        let composer = self.composer_for(&thread, window, cx);
        // The agent's commands and skills, asked up front so `/` lists them
        // before the thread's session has started.
        if self.rendering_focused {
            let ask = thread.read(cx).model.as_ref().and_then(|m| {
                (m.thread.harness.as_str() != loft_protocol::HarnessId::FAKE
                    && m.thread.command_info.is_empty())
                .then(|| m.thread.clone())
            });
            if let Some(thread) = ask {
                self.store
                    .update(cx, |s, cx| s.ensure_commands(&thread, cx));
            }
        }
        let quote_button = {
            let id = thread.read(cx).id.clone();
            self.quote_button(&id, window, cx)
        };
        let tl_width = self
            .timeline_widths
            .entry(thread.read(cx).id.clone())
            .or_default()
            .clone();
        // (What an agent shows of its browser and devices belongs to the page's own chat.)
        let store = self.store.read(cx);
        let is_main =
            !self.rendering_beside && store.selected.as_ref() == Some(&thread.read(cx).id);
        let preview: Vec<AnyElement> = if is_main {
            let browser = self.browser_preview_card(p, window, cx);
            let device = self.device_preview_card(p, browser.is_some(), window, cx);
            browser.into_iter().chain(device).collect()
        } else {
            Vec::new()
        };
        // Put a saved draft back, once, when the thread first loads.
        let saved = thread.read(cx).model.as_ref().map(|m| {
            (
                m.thread.id.clone(),
                m.thread.draft_text().map(str::to_owned),
            )
        });
        if let Some((tid, draft)) = saved
            && self.drafts_restored.insert(tid)
            && let Some(draft) = draft
            && composer.read(cx).value().is_empty()
        {
            let id = thread.read(cx).id.clone();
            crate::media::offered(&self.store, &id, &draft, cx);
            composer.update(cx, |c, cx| c.set_value(draft, window, cx));
        }
        if thread.read(cx).model.is_some() {
            let id = thread.read(cx).id.clone();
            self.take_moved(&id, window, cx);
        }
        // An empty chat comes up to be typed in. (A tap doesn't ask for the
        // keyboard.)
        if is_main {
            use gpui_kit::component::WindowExt as _;
            let blank = (thread.read(cx).model.as_ref())
                .filter(|m| m.items.is_empty())
                .map(|m| m.thread.id.clone());
            if blank.is_some()
                && blank != self.ready_to_type
                && !window.last_input_was_touch()
                && !window.has_active_dialog(cx)
                // (Nor from a name that is being typed.)
                && self.renaming.is_none()
                && !self.side_keys.focus.is_focused(window)
                && !self.store.read(cx).is_put_away(&thread.read(cx).id)
            {
                composer.update(cx, |c, cx| c.focus(window, cx));
            }
            self.ready_to_type = blank;
        }
        // Where a pending worktree starts, and the controls to change it.
        let pending = thread.read(cx).model.as_ref().and_then(|m| {
            (m.items.is_empty()
                && m.thread.parent.is_none()
                // (A chat outside projects says where it works on a line of its own.)
                && m.thread.folder.is_none()
                && m.thread.workspace.is_new_worktree())
            .then(|| {
                (
                    m.thread.id.clone(),
                    m.thread.project_id.clone(),
                    m.thread.workspace.clone(),
                )
            })
        });
        let base_row = match pending {
            Some((tid, project_id, workspace)) => {
                self.store
                    .update(cx, |s, cx| s.ensure_branches(&project_id, cx));
                let list = self
                    .store
                    .read(cx)
                    .branches
                    .get(&project_id)
                    .cloned()
                    .unwrap_or_default();
                let base = crate::branch_picker::effective_base(&workspace, &list);
                Some(self.worktree_base_row(&tid, &project_id, base, &list, p, window, cx))
            }
            None => None,
        };
        let chat = (thread.read(cx).model.as_ref()).map(|m| {
            (
                m.thread.clone(),
                !m.items.is_empty() || m.thread.parent.is_some(),
            )
        });
        if let Some((chat, has_begun)) = &chat {
            self.goes_with(chat, *has_begun, cx);
        }
        let archived = chat.and_then(|(chat, _)| self.archived_strip(&chat.id, p, cx));
        let is_put_away = archived.is_some();
        let fork_parent = thread
            .read(cx)
            .model
            .as_ref()
            .and_then(|m| m.thread.parent.clone());
        let fork_bar = fork_parent.map(|parent| self.fork_bar(parent, p, cx));
        let turn_map = self.turn_map(&thread, p, cx);
        let find_bar = self.find_bar(&thread.read(cx).id.clone(), p, window, cx);
        let ask_form = self.ask_form_for(&thread, window, cx);
        let change = self.change_card_for(&thread, window, cx);
        // A question comes in the place of an empty message box.
        let is_empty = self.is_box_empty(&thread.read(cx).id, &composer, cx);
        let stands_for_box = ask_form.as_ref().is_some_and(|form| {
            form.update(cx, |form, _| form.meets_box(is_empty));
            let stands_for_box = form.read(cx).stands_for_box();
            // Whatever hands the box the keys means what stands there now.
            let box_focus = gpui_kit::Focusable::focus_handle(composer.read(cx), cx);
            if stands_for_box && box_focus.is_focused(window) {
                form.update(cx, |form, cx| form.take_keys(window, cx));
            }
            stands_for_box
        });
        let state = thread.read(cx);
        let Some(model) = state.model.as_ref() else {
            return v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .child(Spinner::new().color(p.muted_foreground))
                .into_any_element();
        };
        let thread_id = model.thread.id.clone();
        let running = model.running_turn().is_some();
        // The empty composer shows the agent's suggested next message.
        let offers_suggestion =
            !running && suggestion(&model.thread).is_some() && composer.read(cx).value().is_empty();
        // What the agent wants to be allowed stands above the message box, a
        // card at a time. (Its step's line only says that it waits.)
        let permission = crate::ask::first_open(model)
            .filter(|req| !crate::ask::is_form(req) && !req.is_change())
            .map(|req| {
                // Say whose request it is when a subagent asks.
                let from = req
                    .item_id
                    .as_ref()
                    .and_then(|id| model.items.iter().find(|i| &i.id == id))
                    .and_then(|i| i.parent_id.as_ref())
                    .and_then(|pid| model.items.iter().find(|i| &i.id == pid))
                    .and_then(|parent| match &parent.body {
                        loft_protocol::ItemBody::ToolCall { title, .. } => Some(title.clone()),
                        _ => None,
                    });
                v_flex()
                    .gap_1()
                    .children(from.map(|title| {
                        h_flex()
                            .gap_1p5()
                            .px_1()
                            .text_xs()
                            .text_color(p.muted_foreground)
                            .child(crate::brand::agent_logo(
                                model.thread.harness.as_str(),
                                px(12.),
                                p,
                            ))
                            .child(crate::items::subagent_asks(&title))
                    }))
                    .child(crate::ask::permission::card(
                        req,
                        &self.store,
                        p,
                        &model.thread.cwd,
                        &model.thread.harness,
                        window.viewport_size().height,
                        cx,
                    ))
                    .into_any_element()
            });
        let pinned_id = (model.open_requests().next()).map_or(String::new(), |r| r.id.to_string());
        let asks = crate::ask::first_open(model).is_some_and(|req| !req.holds_no_turn());
        // (A question and a permission have their own scrolling and shadow.)
        let (question, form) = match ask_form {
            Some(form) if form.read(cx).request.kind != loft_protocol::RequestKind::Secret => {
                (Some(form), None)
            }
            form => (None, form),
        };
        let pinned: Vec<AnyElement> = (form.map(|form| form.into_any_element()).into_iter())
            .chain(crate::picks_up::low_card(model, &self.store, p))
            .collect();
        // Nothing said yet, and nothing waiting to be.
        let box_name = match model.thread.is_started() {
            true => format!("Reply in {}", model.thread.title),
            false => "Message".to_owned(),
        };
        let empty = model.items.is_empty()
            && model.queue.is_empty()
            && !state
                .rows
                .iter()
                .any(|r| matches!(r, crate::store::Row::Queued(_)));
        // Where it works: a project's folder, or none (a chat).
        let project_entry = {
            let store = self.store.read(cx);
            (store.workspace.projects.iter())
                .find(|p| p.id == model.thread.project_id)
                .filter(|p| !store.is_chats(p))
                .cloned()
        };
        let project = project_entry.as_ref().map(|p| p.name.clone());
        let about = model.thread.without_commands();
        let scroller_state = state.scroller.clone();
        let following = scroller_state.read(cx).is_following_tail();
        let narrow = theme::is_narrow(window);
        // Room for all of its words under the message (0: not drawn yet).
        // (Then as wide as the last chat was, so that nothing jumps when it is.)
        let column = match tl_width.get() {
            0. => self.last_column,
            width => width,
        };
        self.last_column = column;
        let roomy = if column == 0. {
            !narrow
        } else {
            column >= 620.
        };
        let hero =
            (project_entry.as_ref()).filter(|_| empty && is_main && model.thread.is_coordinator());
        // Cue is on a project's page however narrow it is.
        let cue_stands = roomy || hero.is_some();
        let cue = (is_main && !is_put_away).then(|| {
            let there = self.store.read(cx).conn == crate::store::ConnState::Connected;
            let typed = composer.read(cx).value().chars().count();
            let now = chrono::Utc::now().timestamp_millis();
            aere_cue::News {
                below: !pinned.is_empty()
                    || question.is_some()
                    || permission.is_some()
                    || change.is_some(),
                ..crate::cue::news(model, empty, there, typed, now)
            }
        });
        // Further up in a chat its words are where he would be.
        let cue_aside = !empty && !following;
        // Clear of the details card floating over the right margin.
        let inset = self.details_inset;
        let side_pad = if narrow { 12. } else { 24. };
        let pad = px(side_pad + inset);
        let pending = self
            .attachments
            .get(&thread_id)
            .cloned()
            .unwrap_or_default();
        let strip = crate::attachments::strip(&pending, p, {
            let view = cx.entity().downgrade();
            let id = thread_id.clone();
            move |ix, _, cx| {
                let _ = view.update(cx, |this, cx| {
                    if let Some(list) = this.attachments.get_mut(&id)
                        && ix < list.len()
                    {
                        list.remove(ix);
                    }
                    cx.notify();
                });
            }
        });

        let timeline = if empty {
            // Down to the message box, which stands in the middle.
            v_flex()
                .flex_1()
                .w_full()
                .min_w_0()
                .px(px(side_pad))
                .pr(pad)
                .items_center()
                .justify_end()
                .gap_3()
                .child(match &project {
                    Some(name) if model.thread.is_coordinator() => {
                        let name = crate::command_text::line(name, 60);
                        let words = format!("What’s next for {name}?");
                        // As large as in a wide one wherever that fits.
                        let fits =
                            new_chat::hero_width(&words, window) * zoom <= column - 2. * side_pad;
                        new_chat::hero(words, roomy || fits, zoom, p)
                    }
                    _ => new_chat::hero("What should we work on?", roomy, zoom, p),
                })
                .when_some(model.thread.parent.clone(), |d, parent| {
                    let store = self.store.read(cx);
                    let title = (store.workspace.threads.iter())
                        .find(|t| t.id == parent.thread_id)
                        .map(|t| format!("“{}”", t.title))
                        .unwrap_or_else(|| "a deleted chat".into());
                    d.child(
                        h_flex()
                            .max_w_full()
                            .gap_1p5()
                            .items_center()
                            .text_color(p.muted_foreground)
                            .child(Icon::new(IconName::GitFork).small().flex_none())
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .child(format!("Forked from {title}")),
                            ),
                    )
                })
                .child(match cue.is_some() && cue_stands {
                    true => self.cue.read(cx).room_in_new().into_any_element(),
                    false => div().flex_none().h(px(8.)).into_any_element(),
                })
                .into_any_element()
        } else {
            let [earlier, later] = crate::reader::further(&scroller_state, window, cx);
            // What the chat lies on.
            let paper = match self.rendering_beside {
                true => p.background,
                false => p.page,
            };
            let palette = Palette {
                page: paper,
                ..large.clone()
            };
            let released = thread_id.clone();
            v_flex()
                .flex_1()
                .min_h_0()
                // Text selected in it: a Quote button where the mouse let go.
                .capture_any_mouse_up(cx.listener(
                    move |this, e: &gpui_kit::MouseUpEvent, window, cx| {
                        if e.button == gpui_kit::MouseButton::Left {
                            this.selection_released(released.clone(), e.position, window, cx);
                        }
                    },
                ))
                .children(quote_button)
                .children(fork_bar)
                .children(earlier)
                .child(chat_parts::timeline(
                    "timeline",
                    &thread,
                    &self.store,
                    &palette,
                    paper,
                    following,
                    roomy,
                    inset,
                    cx,
                ))
                .children(later)
                // Right click: Copy, and Quote, for what is selected.
                .context_menu(compose::timeline_menu(cx.entity().downgrade()))
                .into_any_element()
        };

        let asks_in_words = question_in(model).is_some();
        let can_stop = self.can_stop(&thread_id, cx);
        // Nothing about folders stands under the message box: they are behind
        // its +. A branch the person had it begin from does, and among
        // Aere Agents' extras where a chat that hasn't begun works. (A
        // coordinator is always in its project's.)
        let has_place = model.thread.parent.is_none() && !model.thread.is_coordinator();
        let is_extra = theme::extras(cx);
        let place = (empty && has_place && (is_extra || base_row.is_some())).then(|| {
            // (One outside projects has its folders behind the +.)
            let is_apart = (self.project_of(&model.thread, cx)).is_none();
            let button = (is_extra && !is_apart).then(|| {
                let (view, store, id) = (cx.entity(), self.store.clone(), thread_id.clone());
                let folder = project.clone().unwrap_or_else(|| "No folder".into());
                place_button("folder", IconName::Folder, folder, p).on_click(
                    move |_, window, cx| {
                        crate::new_in::open_moving(id.clone(), view.clone(), &store, window, cx)
                    },
                )
            });
            h_flex()
                .pt(px(6.))
                .gap_1()
                .items_center()
                .flex_wrap()
                .children(button)
                .when(project.is_some(), |d| {
                    let workspace = &model.thread.workspace;
                    d.child(workspace_picker(&thread_id, workspace, &self.store, p))
                })
                .children(base_row)
        });
        let choices = {
            let widest = if empty {
                new_chat::BOX * zoom
            } else {
                f32::from(large.content_width)
            };
            // (What its panel covers of a chat is no room.)
            let covers = match is_main && !empty {
                true => self.sides.covers.get(),
                false => 0.,
            };
            let room = (column - covers).min(widest) - 2. * side_pad - 120.;
            self.choices(&about, room, p, window, cx)
        };
        let recent = match empty {
            true => self.recent_list(&thread_id, p, window, cx),
            false => None,
        };
        let measure = (empty && self.rendering_focused)
            .then(|| self.measures_the_box(recent.is_some(), &thread_id, cx));
        let action = self.send_and_stop(&thread_id, &composer, asks_in_words, p, cx);
        let queue = self.queue_field(&thread_id, p, cx);
        let note = self.note_line(&thread_id, p);
        let handoff = {
            let t = thread.read(cx);
            let there = self.store.read(cx);
            t.model
                .as_ref()
                .and_then(|model| crate::project::handoff::summary_of(model, &t.passing, there))
        };
        let handoff = handoff
            .and_then(|summary| crate::project::handoff::render(summary, self.store.clone(), p));
        let over = match hero.is_some() {
            true => project_hero::OVER,
            false => new_chat::OVER,
        };
        let mut chips = strip;
        chips.extend(self.paste_chips(&thread_id, p, cx));

        v_flex()
            .relative()
            .flex_1()
            .min_h_0()
            // Dragging the mini browser by its title bar moves it, kept
            // inside the conversation.
            .on_drag_move(cx.listener(
                |this, e: &gpui_kit::DragMoveEvent<DraggedPreview>, _, cx| {
                    let dragged = e.drag(cx);
                    let (grab, card, device) = (dragged.grab.get(), dragged.card, dragged.device);
                    let room = e.bounds;
                    // The card's top left (its border is outside the bar).
                    let left = e.event.position.x - grab.x - px(1.) - room.origin.x;
                    let top = e.event.position.y - grab.y - px(1.) - room.origin.y;
                    let at = gpui_kit::point(
                        room.size.width - left - card.width,
                        room.size.height - top - card.height,
                    );
                    let at = Some(keep_preview_in(at, room.size, card));
                    if device {
                        this.device_preview_at = at;
                    } else {
                        this.browser_preview_at = at;
                    }
                    cx.notify();
                },
            ))
            // Its edges and corners resize the floating device.
            .on_drag_move(cx.listener(Self::resize_device_card))
            .children(archived)
            .child(
                div()
                    .flex_1()
                    // Under the words of a new chat there is more room than over them.
                    .when(empty, |d| new_chat::grows(d, over))
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .relative()
                    .child(timeline)
                    .children(turn_map)
                    .children(find_bar)
                    .child({
                        let width = tl_width.clone();
                        let (drawn, visible) = {
                            let t = thread.read(cx);
                            (t.drawn_messages.clone(), t.visible_messages.clone())
                        };
                        gpui_kit::canvas(
                            move |bounds, window, _| {
                                let w = f32::from(bounds.size.width);
                                if (width.get() - w).abs() > 0.5 {
                                    width.set(w);
                                    window.refresh();
                                }
                                // Your messages drawn this frame that are in
                                // view (the list draws a little beyond it).
                                let mut now: Vec<usize> = drawn
                                    .borrow_mut()
                                    .drain()
                                    .filter(|(_, b)| {
                                        b.bottom() > bounds.top() && b.top() < bounds.bottom()
                                    })
                                    .map(|(row, _)| row)
                                    .collect();
                                now.sort_unstable();
                                if *visible.borrow() != now {
                                    *visible.borrow_mut() = now;
                                    window.refresh();
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .size_full()
                    }),
            )
            .child(
                div()
                    .px(px(side_pad))
                    .pr(pad)
                    .pb(if narrow { px(12.) } else { px(20.) })
                    .pt_1()
                    .flex()
                    .justify_center()
                    .child(
                        v_flex()
                            .relative()
                            .w_full()
                            .min_w_0()
                            // As wide as the words over it.
                            .max_w(match empty {
                                true => px(new_chat::BOX * zoom),
                                false => large.content_width - px(2. * side_pad),
                            })
                            .gap_1()
                            // A press on Esc says no to what waits, and stops.
                            .when(asks, |d| {
                                let id = thread_id.clone();
                                d.on_action(cx.listener(
                                    move |this,
                                          _: &gpui_kit::component::input::Escape,
                                          window,
                                          cx| {
                                        this.escape_stops(&id, window, cx);
                                    },
                                ))
                            })
                            // Cue looks over whatever is on top here.
                            .children(cue.is_some().then(|| self.cue.read(cx).edge()))
                            .when(!pinned.is_empty(), |d| {
                                // A long one scrolls: its buttons and the box
                                // below stay in the window.
                                d.child(PinnedCards {
                                    id: pinned_id.into(),
                                    cards: pinned,
                                })
                            })
                            .children(permission.map(|card| div().pb(px(8.)).child(card)))
                            .children(change.map(|card| div().pb(px(8.)).child(card)))
                            .children(question.map(|question| {
                                let room = if stands_for_box { px(0.) } else { px(8.) };
                                div().pb(room).child(question)
                            }))
                            .children(
                                self.completion
                                    .as_ref()
                                    .filter(|c| c.thread_id == thread_id)
                                    .map(|c| {
                                        let view = cx.entity().downgrade();
                                        crate::completion::popover(c, p, move |ix, window, cx| {
                                            let _ = view.update(cx, |this, cx| {
                                                this.accept_completion(Some(ix), window, cx)
                                            });
                                        })
                                    }),
                            )
                            .children(queue)
                            .children(note)
                            .children(handoff)
                            .child(
                                chat_parts::composer_card()
                                    .when(stands_for_box, |d| d.hidden())
                                    .map(crate::ask::shown_as_box)
                                    .debug_selector(|| "message box".into())
                                    .child(self.sees_the_box(true))
                                    .child(ink::sheet(p.foreground, p))
                                    .child(self.place.message_box())
                                    .when(is_put_away, |d| d.opacity(0.55))
                                    // While completions show, ↑/↓/⏎/⇥/esc drive them
                                    // instead of the textarea.
                                    // With nothing typed (or a recalled prompt
                                    // as it came), they recall sent prompts.
                                    .capture_action({
                                        let id = thread_id.clone();
                                        cx.listener(
                                            move |this,
                                                  _: &gpui_kit::component::input::MoveUp,
                                                  window,
                                                  cx| {
                                                if let Some(c) = &mut this.completion {
                                                    c.move_by(-1);
                                                    cx.stop_propagation();
                                                    cx.notify();
                                                } else if this.up_takes_back(&id, window, cx)
                                                    || this.recall_step(&id, true, window, cx)
                                                {
                                                    cx.stop_propagation();
                                                }
                                            },
                                        )
                                    })
                                    .capture_action({
                                        let id = thread_id.clone();
                                        cx.listener(
                                            move |this,
                                                  _: &gpui_kit::component::input::MoveDown,
                                                  window,
                                                  cx| {
                                                if let Some(c) = &mut this.completion {
                                                    c.move_by(1);
                                                    cx.stop_propagation();
                                                    cx.notify();
                                                } else if this.recall_step(&id, false, window, cx)
                                                    || this.goes_to_recent(&id, window, cx)
                                                {
                                                    cx.stop_propagation();
                                                }
                                            },
                                        )
                                    })
                                    .capture_action({
                                        let id = thread_id.clone();
                                        cx.listener(
                                            move |this,
                                                  enter: &gpui_kit::component::input::Enter,
                                                  window,
                                                  cx| {
                                                let is_marked = (this.completion.as_ref())
                                                    .is_some_and(|c| c.selected.is_some());
                                                if enter.shift {
                                                    cx.stop_propagation();
                                                    this.new_line(&id, window, cx);
                                                } else if is_marked {
                                                    cx.stop_propagation();
                                                    this.accept_completion(None, window, cx);
                                                }
                                            },
                                        )
                                    })
                                    .capture_action({
                                        let id = thread_id.clone();
                                        cx.listener(
                                            move |this,
                                                  _: &gpui_kit::component::input::IndentInline,
                                                  window,
                                                  cx| {
                                                if this.completion.is_some() {
                                                    cx.stop_propagation();
                                                    this.accept_completion(None, window, cx);
                                                } else if this.take_suggestion(&id, window, cx)
                                                    || this.queue_key(
                                                        &id,
                                                        aere_box::queue::Key::Tab,
                                                        window,
                                                        cx,
                                                    )
                                                {
                                                    cx.stop_propagation();
                                                }
                                            },
                                        )
                                    })
                                    .capture_action({
                                        let id = thread_id.clone();
                                        cx.listener(
                                            move |this,
                                                  _: &gpui_kit::component::input::Escape,
                                                  window,
                                                  cx| {
                                                this.escape_in_box(&id, window, cx);
                                            },
                                        )
                                    })
                                    // On Linux and Windows ⌃X is Cut, which has nothing to do
                                    // with nothing selected.
                                    .capture_action({
                                        let (id, composer) = (thread_id.clone(), composer.clone());
                                        cx.listener(
                                            move |this,
                                                  _: &gpui_kit::component::input::Cut,
                                                  _,
                                                  cx| {
                                                if !crate::host::is_mac()
                                                    && composer.read(cx).selected_range().is_empty()
                                                    && this.leader_key(&id, cx)
                                                {
                                                    cx.stop_propagation();
                                                }
                                            },
                                        )
                                    })
                                    .capture_action({
                                        let id = thread_id.clone();
                                        cx.listener(
                                            move |this,
                                                  _: &gpui_kit::component::input::Undo,
                                                  _,
                                                  cx| {
                                                if this.undo_fold(&id, false, cx) {
                                                    cx.stop_propagation();
                                                }
                                            },
                                        )
                                    })
                                    .capture_action({
                                        let id = thread_id.clone();
                                        cx.listener(
                                            move |this,
                                                  _: &gpui_kit::component::input::Redo,
                                                  _,
                                                  cx| {
                                                if this.undo_fold(&id, true, cx) {
                                                    cx.stop_propagation();
                                                }
                                            },
                                        )
                                    })
                                    // ⌘V with an image on the clipboard attaches it;
                                    // text pastes fall through to the textarea.
                                    .capture_action({
                                        let id = thread_id.clone();
                                        cx.listener(
                                            move |this,
                                                  _: &gpui_kit::component::input::Paste,
                                                  window,
                                                  cx| {
                                                this.paste_in_composer(&id, window, cx);
                                            },
                                        )
                                    })
                                    .on_drag_move({
                                        let id = thread_id.clone();
                                        cx.listener(
                                            move |this,
                                                  e: &gpui_kit::DragMoveEvent<
                                                gpui_kit::ExternalPaths,
                                            >,
                                                  _,
                                                  cx| {
                                                let is_over = e.bounds.contains(&e.event.position);
                                                this.files_are_over(&id, is_over, cx);
                                            },
                                        )
                                    })
                                    .on_drop({
                                        let id = thread_id.clone();
                                        cx.listener(
                                            move |this, paths: &gpui_kit::ExternalPaths, _, cx| {
                                                this.cue_swallows(&id, cx);
                                                this.attach_paths(
                                                    id.clone(),
                                                    paths.paths().to_vec(),
                                                    cx,
                                                );
                                            },
                                        )
                                    })
                                    // A thread dragged here is context for
                                    // the message (over the pane's drop zones).
                                    .children(self.composer_drop_target(&thread_id, p, cx))
                                    .when(!chips.is_empty(), |d| {
                                        let row = h_flex().gap_2().flex_wrap().px_1().pt(px(5.));
                                        d.child(row.children(chips))
                                    })
                                    .children(self.note_chips(&thread_id, p, cx))
                                    .children(self.replying_to.get(&thread_id).map(|reply| {
                                        let id = thread_id.clone();
                                        crate::reply::composer_bar(
                                            reply,
                                            p,
                                            cx.listener(move |this, _, _, cx| {
                                                this.cancel_reply(&id, cx);
                                            }),
                                        )
                                    }))
                                    .child(
                                        self.with_queue_keys(div(), &thread_id, &composer, cx)
                                            .key_context("Composer")
                                            .pt_1()
                                            .when(empty, |d| d.min_h(px(52.)))
                                            .child(chat_parts::textarea(
                                                &composer,
                                                box_name.into(),
                                                zoom,
                                                is_put_away,
                                                false,
                                            ))
                                            // The browser's own paste (⌘V there)
                                            // brings images too.
                                            .when(crate::host::IS_WEB, |d| {
                                                let this = cx.weak_entity();
                                                let id = thread_id.clone();
                                                d.relative().child(crate::browser_paste::hook(
                                                    composer.clone(),
                                                    std::rc::Rc::new(move |item, _, cx| {
                                                        this.update(cx, |this, cx| {
                                                            this.take_paste(&id, item, cx)
                                                        })
                                                        .unwrap_or(false)
                                                    }),
                                                ))
                                            }),
                                    )
                                    .children(self.dictation_preview(&thread_id, p))
                                    .child(
                                        div().relative().child(self.sees_the_box(false)).child(
                                            choices.bar(
                                                self.add_button(&thread_id, empty, p, window, cx),
                                                h_flex()
                                                    .flex_none()
                                                    .gap_2()
                                                    .items_center()
                                                    .when(roomy && offers_suggestion, |d| {
                                                        d.child(
                                                            div()
                                                                .text_sm()
                                                                .text_color(p.muted_foreground)
                                                                .child(crate::keymap::display(
                                                                    "tab",
                                                                )),
                                                        )
                                                    })
                                                    .children(
                                                        self.dictation_controls(&thread_id, p, cx),
                                                    )
                                                    .child(action)
                                                    .into_any_element(),
                                            ),
                                        ),
                                    )
                                    // Nothing goes on in a project that was put away. (What still
                                    // runs there can be stopped: its button is in the corner.)
                                    .when(is_put_away, |d| {
                                        let corner = px(if can_stop { 52. } else { 0. });
                                        let over = || div().absolute().left_0().occlude();
                                        d.child(over().top_0().right_0().bottom(corner))
                                            .child(over().bottom_0().right(corner).h(corner))
                                    }),
                            )
                            .children(place)
                            .children(
                                hero.map(|project| project_hero::under_the_box(project, p, cx)),
                            )
                            .children(recent)
                            .children(measure),
                    )
                    .when(is_main && !empty, |d| {
                        d.child(project_hero::Covered(self.sides.covers.clone()))
                    }),
            )
            .when(empty, |d| {
                d.child(new_chat::grows(div().flex_1(), 1. - over))
            })
            // Last, so it floats over the conversation.
            .when(!preview.is_empty(), |d| {
                let room = self.preview_room.clone();
                d.child(
                    gpui_kit::canvas(move |bounds, _, _| room.set(bounds.size), |_, _, _, _| {})
                        .absolute()
                        .size_full(),
                )
            })
            .children(cue.map(|news| {
                self.cue
                    .update(cx, |cue, cx| cue.tell(&news, cue_stands, cue_aside, p, cx));
                self.cue.clone()
            }))
            .children(preview)
            .into_any_element()
    }

    /// Whether the sidebar lists `thread`. A new thread isn't one yet: it
    /// shows once it has a message, or something typed for one (a saved
    /// draft, text in its composer, or pictures waiting to go with it).
    fn lists_thread(&self, thread: &loft_protocol::Thread) -> bool {
        thread.is_started()
            || thread.parent.is_some()
            || thread.draft_text().is_some()
            || self.typed.contains(&thread.id)
            || self
                .attachments
                .get(&thread.id)
                .is_some_and(|waiting| !waiting.is_empty())
    }

    /// "From ⎇ main ▾ · Local | origin" under the workspace picker.
    #[allow(clippy::too_many_arguments)]
    fn worktree_base_row(
        &mut self,
        thread_id: &ThreadId,
        project_id: &loft_protocol::ProjectId,
        base: Option<loft_protocol::WorktreeBase>,
        list: &loft_protocol::BranchList,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use gpui_kit::component::popover::Popover;
        let picker = match &self.branch_picker {
            Some(b) if b.read(cx).thread_id() == thread_id => b.clone(),
            _ => {
                let (store, t, pid) = (self.store.clone(), thread_id.clone(), project_id.clone());
                let picker =
                    cx.new(|cx| crate::branch_picker::BranchPicker::new(store, t, pid, window, cx));
                let sub = cx.subscribe(&picker, |this, _, event, cx| match event {
                    crate::branch_picker::BranchPickerEvent::Close => {
                        this.branch_picker_open = false;
                        cx.notify();
                    }
                });
                self._subs.push(sub);
                self.branch_picker = Some(picker.clone());
                if self.branch_picker_open {
                    picker.update(cx, |p, cx| p.reset(window, cx));
                }
                picker
            }
        };
        if self.branch_asked.as_ref() == Some(thread_id) {
            self.branch_asked = None;
            self.branch_picker_open = true;
            picker.update(cx, |p, cx| p.reset(window, cx));
        }
        let focus = picker.read(cx).search_focus(cx);
        let open = self.branch_picker_open && self.rendering_focused;
        let branch = base.as_ref().map(|b| b.branch.clone());
        let of = branch.as_ref().map(|branch| format!("Branch: {branch}"));
        let trigger = buttons::bare("worktree-base").low();
        let trigger = trigger.accessibility_label(of.unwrap_or("Choose a branch".into()));
        let trigger = trigger.child(
            h_flex()
                .gap_1()
                .items_center()
                .child(Icon::new(IconName::GitBranch).xsmall().text_color(p.accent))
                .child(
                    div()
                        .max_w(px(220.))
                        .truncate()
                        .text_color(p.foreground)
                        .child(branch.clone().unwrap_or_else(|| "Choose a branch".into())),
                )
                .child(
                    Icon::new(IconName::ChevronDown)
                        .xsmall()
                        .text_color(p.faint_foreground),
                ),
        );
        let branch_popover = Popover::new("worktree-base-popover")
            .anchor(gpui_kit::Anchor::TopCenter)
            .offset(px(6.))
            .p_0()
            .open(open)
            .track_focus(&focus)
            .on_open_change(cx.listener({
                let picker = picker.clone();
                move |this, open: &bool, window, cx| {
                    this.branch_picker_open = *open;
                    if *open {
                        picker.update(cx, |p, cx| p.reset(window, cx));
                    }
                    cx.notify();
                }
            }))
            .trigger(trigger)
            .content(move |_, _, _| picker.clone());

        // Local copy or the remote's. Switching lands on that source's main
        // branch; the branch list then shows only its branches.
        let remote = crate::branch_picker::main_remote(list);
        let from_remote = base.as_ref().is_some_and(|b| b.remote.is_some());
        let mut source = h_flex().gap(px(2.)).p(px(2.)).rounded(px(8.)).bg(p.muted);
        for (is_remote, label, icon, available) in [
            (
                false,
                "Local".to_owned(),
                IconName::Laptop,
                !list.local.is_empty(),
            ),
            (
                true,
                remote.clone().unwrap_or_else(|| "origin".into()),
                IconName::Cloud,
                remote.is_some(),
            ),
        ] {
            let active = from_remote == is_remote;
            let (store, t) = (self.store.clone(), thread_id.clone());
            let target = crate::branch_picker::source_default(
                list,
                if is_remote { remote.clone() } else { None },
            );
            source = source.child(
                h_flex()
                    .id(SharedString::from(format!("base-source-{is_remote}")))
                    .gap_1()
                    .items_center()
                    .px_2()
                    .py(px(2.))
                    .rounded(px(6.))
                    .text_xs()
                    .when(active, |d| {
                        d.bg(p.elevated)
                            .text_color(p.foreground)
                            .font_weight(FontWeight::MEDIUM)
                            .shadow_sm()
                    })
                    .when(!active && available, |d| {
                        d.cursor_pointer()
                            .text_color(p.muted_foreground)
                            .hover(|d| d.text_color(p.foreground))
                    })
                    .when(!available, |d| {
                        d.text_color(p.faint_foreground).opacity(0.5)
                    })
                    .child(Icon::new(icon).xsmall())
                    .child(label.clone())
                    .says(label)
                    .picked(active)
                    .when(!active && available, |d| {
                        d.on_click(move |_, _, cx| {
                            let (t, target) = (t.clone(), target.clone());
                            store.update(cx, |s, cx| s.set_thread_workspace(t, true, target, cx));
                        })
                    }),
            );
        }
        h_flex()
            .gap_2()
            .items_center()
            .text_xs()
            .text_color(p.faint_foreground)
            .child("From")
            .child(branch_popover)
            .child(source)
            .into_any_element()
    }

    /// The mini browser's page, in the side panel.
    fn opens_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.browser_preview = false;
        self.open_panel();
        let page = self.browser_preview_page.clone();
        let thread = self.store.read(cx).selected.clone();
        self.panel.update(cx, |p, cx| {
            p.show(Tab::Browser, window, cx);
            if let (Some(t), Some(page)) = (thread, page) {
                p.show_page(&t, &page, window, cx);
            }
        });
        cx.notify();
    }

    /// The floating mini browser (bottom right of the conversation).
    fn browser_preview_card(
        &mut self,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.browser_preview || self.browser_in_panel(cx) {
            return None;
        }
        let thread_id = self.store.read(cx).selected.clone()?;
        let panel = self.panel.read(cx);
        let browser = self
            .browser_preview_page
            .as_ref()
            .and_then(|id| panel.page_view(&thread_id, id, cx))
            .or_else(|| panel.existing_browser(&thread_id, cx))?;
        const W: f32 = PREVIEW_W;
        const H: f32 = PREVIEW_H;
        let (title, surface) = {
            let b = browser.read(cx);
            let title = b
                .title()
                .map(str::to_owned)
                .or_else(|| b.url().map(str::to_owned))
                .unwrap_or_else(|| "Browser".into());
            (title, b.picture())
        };
        // Not looked at yet: it joins the tab, and draws once a picture is in.
        if surface.is_none() {
            browser.update(cx, |b, cx| b.watch(cx));
        }
        let surface = match surface {
            Some((picture, _, _)) => {
                use gpui_kit::StyledImage as _;
                gpui_kit::img(picture)
                    .size_full()
                    .object_fit(gpui_kit::ObjectFit::Contain)
                    .into_any_element()
            }
            None => h_flex()
                .size_full()
                .items_center()
                .justify_center()
                .child(Spinner::new().xsmall().color(p.muted_foreground))
                .into_any_element(),
        };
        let loading = browser.read(cx).is_loading();
        let at = match self.browser_preview_at {
            Some(at) => keep_preview_in(at, self.preview_room.get(), preview_card()),
            None => gpui_kit::point(px(20.), px(150.)),
        };
        let open = buttons::main("preview-open").on_row().label("Open");
        let open = open.on_click(cx.listener(|this, _, window, cx| {
            cx.stop_propagation();
            this.opens_preview(window, cx);
        }));
        let dock = buttons::hidden_dock("preview-page", [open], p, window, cx);
        Some(
            v_flex()
                .absolute()
                .occlude()
                .right(at.x)
                .bottom(at.y)
                .w(px(W + 2.))
                .rounded(px(12.))
                .overflow_hidden()
                .border_1()
                .border_color(p.border)
                .bg(p.elevated)
                .shadow_lg()
                .child(
                    h_flex()
                        .id("preview-bar")
                        .h(px(30.))
                        .px_2()
                        .gap_1p5()
                        .items_center()
                        .text_xs()
                        .border_b_1()
                        .border_color(p.border)
                        .cursor(gpui_kit::CursorStyle::OpenHand)
                        .on_drag(
                            DraggedPreview::new(preview_card(), false),
                            |d, grab, _, cx| {
                                d.grab.set(grab);
                                cx.new(|_| d.clone())
                            },
                        )
                        .child(if loading {
                            Spinner::new()
                                .xsmall()
                                .color(p.muted_foreground)
                                .into_any_element()
                        } else {
                            Icon::new(IconName::Globe)
                                .xsmall()
                                .text_color(p.muted_foreground)
                                .into_any_element()
                        })
                        .child(div().flex_1().min_w_0().truncate().child(title))
                        .child(
                            buttons::close("preview-close")
                                .xsmall()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.browser_preview = false;
                                    cx.notify();
                                })),
                        ),
                )
                .child(
                    div()
                        .id("preview-page")
                        .group("preview-page")
                        .relative()
                        .w(px(W))
                        .h(px(H))
                        .flex()
                        .flex_col()
                        .cursor_pointer()
                        .says_quietly("Open the browser")
                        .child(surface)
                        .child(dock)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.opens_preview(window, cx);
                        })),
                )
                .into_any_element(),
        )
    }

    /// The picker for `thread_id`, made on first use and remade when the
    /// selected thread changes.
    fn model_picker_for(
        &mut self,
        thread_id: &ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<crate::model_picker::ModelPicker> {
        if let Some((picker, _)) = self.model_pickers.get(thread_id) {
            return picker.clone();
        }
        let store = self.store.clone();
        let id = thread_id.clone();
        let picker = cx.new(|cx| crate::model_picker::ModelPicker::new(store, id, window, cx));
        let sub = cx.subscribe_in(
            &picker,
            window,
            |this, picker, event, window, cx| match event {
                crate::model_picker::PickerEvent::Close => {
                    this.picker_open = None;
                    let id = picker.read(cx).thread_id().clone();
                    if let Some(composer) = this.composers.get(&id) {
                        composer.update(cx, |c, cx| c.focus(window, cx));
                    }
                    this.store.update(cx, |s, cx| s.agent_chosen(id, cx));
                    cx.notify();
                }
            },
        );
        // Only threads still shown keep theirs.
        let store = self.store.read(cx);
        self.model_pickers
            .retain(|id, _| store.pane_at(id).is_some() || store.thread_beside() == Some(id));
        self.model_pickers
            .insert(thread_id.clone(), (picker.clone(), sub));
        picker
    }

    /// No chat open: a new one starts by itself, unless there is no agent
    /// to talk to yet.
    fn render_welcome(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if self.first_start.is_none() && crate::first_start::is_due(self.store.read(cx)) {
            let (store, cue) = (self.store.clone(), self.cue.clone());
            let page = cx.new(|cx| crate::first_start::FirstStart::new(&store, cue, cx));
            self.first_start = Some(page);
        }
        // It stays until the first chat is there.
        if let Some(page) = &self.first_start {
            return v_flex().flex_1().child(page.clone()).into_any_element();
        }
        let store = self.store.read(cx);
        let ready = matches!(store.conn, ConnState::Connected)
            && store.has_workspace()
            && store.selected.is_none();
        let first = first_agent(
            &store.default_harness,
            &store.available_harnesses_all(),
            |id| (store.harness_status.get(&HarnessId(id.into()))).map(|s| s.installed),
        );
        if ready
            && !self.welcomed
            && let Some(first) = first
        {
            self.welcomed = true;
            let store = self.store.clone();
            cx.defer(move |cx| {
                store.update(cx, |s, cx| {
                    s.default_harness = first;
                    s.new_chat(None, cx)
                })
            });
        }
        v_flex().flex_1().into_any_element()
    }
}

/// Where a chat works.
pub(crate) fn place_of(
    thread: &loft_protocol::Thread,
    store: &AppStore,
) -> (IconName, Option<String>) {
    match &thread.workspace {
        ThreadWorkspace::Worktree { branch, .. } => (IconName::GitBranch, Some(branch.clone())),
        ThreadWorkspace::NewWorktree { .. } => {
            (IconName::GitBranch, Some("New worktree".to_owned()))
        }
        // Cleaned up; the next message makes a new one.
        ThreadWorkspace::Released { base, .. } => (IconName::GitMerge, Some(format!("In {base}"))),
        ThreadWorkspace::NewWorkbench { parts } => {
            (IconName::Folder, Some(format!("{} folders", parts.len())))
        }
        ThreadWorkspace::Workbench { parts, .. } => {
            (IconName::Folder, Some(format!("{} folders", parts.len())))
        }
        // A folder that Aere made has a name only the daemon reads.
        ThreadWorkspace::Local => {
            let mut projects = store.workspace.projects.iter();
            let project = projects.find(|p| p.id == thread.project_id);
            let its_first = project.and_then(|p| p.folders.first());
            let its_first = its_first
                .map(|f| &f.path)
                .filter(|path| **path == thread.cwd);
            let folder = thread.folder.as_ref().or(its_first);
            (
                IconName::Folder,
                folder.map(|path| loft_protocol::folder_name(path).to_owned()),
            )
        }
    }
}

/// A chat goes by its agent; a project's own by the project.
pub(crate) fn mark_of(
    thread: &loft_protocol::Thread,
    store: &AppStore,
    size: f32,
    p: &Palette,
) -> AnyElement {
    let mut projects = store.workspace.projects.iter();
    match projects.find(|p| thread.is_coordinator() && p.id == thread.project_id) {
        Some(project) => crate::project_icon::badge(project, size, p),
        None => crate::brand::agent_logo(thread.harness.as_str(), px(size), p),
    }
}

/// The narrowest window that has the sidebar beside the conversation unasked.
const SIDEBAR_WINDOW: f32 = 780.;

/// A browser on a phone-sized screen: too narrow for the sidebar beside the
/// conversation.
fn is_phone(width: f32) -> bool {
    crate::host::IS_WEB && width < 640.
}

/// In a browser, the part of the page not covered by the on-screen keyboard
/// (or the phone's notch), when that is less than the whole page.
fn on_screen(window: &Window) -> Option<gpui_kit::Bounds<gpui_kit::Pixels>> {
    if !crate::host::IS_WEB {
        return None;
    }
    let visible = window.fully_visible_bounds();
    let whole = window.viewport_size();
    let min = px(120.);
    (visible.size.width >= min
        && visible.size.height >= min
        && (visible.size != whole || visible.origin != gpui_kit::Point::default()))
    .then_some(visible)
}

impl Render for WorkspaceView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::panel::page::frame_drawn(window);
        crate::reader::sees(window);
        let told = self.told(window, cx);
        if !self.sides.is_pressed {
            self.sync_sides(cx);
        }
        self.place.next_frame();
        if !self.was_drawn {
            let view = cx.weak_entity();
            cx.defer(move |cx| {
                _ = view.update(cx, |this, _| this.was_drawn = true);
            });
        }
        // The cards this frame draws say so again.
        let store = self.store.read(cx);
        let now = cx.background_executor().now();
        store.requests_just_came.borrow_mut().next_frame(now);
        let p = Palette::of(cx);
        if std::mem::take(&mut self.pending_add_project) {
            cx.defer_in(window, |this, window, cx| {
                this.add_project_here_or_there(window, cx);
            });
        }
        let automations_open = self.store.read(cx).automations_open;
        let inbox_open = self.store.read(cx).inbox_open;
        let board_open = self.store.read(cx).board_open;
        let artifacts_open = self.store.read(cx).artifacts_open;
        let has_page = self.store.read(cx).has_page();
        if !artifacts_open {
            self.close_left_library(cx);
        }
        if let Some(page) = self.library_page.clone() {
            page.update(cx, |page, cx| page.is_seen(artifacts_open, cx));
        }
        // The Automations / Inbox / Board page takes the thread's place until one is picked.
        let selected = self.store.read(cx).selected_thread().filter(|_| !has_page);
        if let Some(thread) = &selected
            && thread.read(cx).model.is_some()
            && let Some(dev) = self.dev_tab.take()
        {
            self.apply_dev_tab(&dev, thread, window, cx);
        }
        if self.runs_when_open.is_some() {
            cx.defer_in(window, |this, window, cx| this.run_when_open(window, cx));
        }
        let disconnected = matches!(self.store.read(cx).conn, ConnState::Disconnected(_));
        // A window on another computer says which, and why it can't reach
        // it (SSH's reason, put in words).
        let remote_banner =
            self.store
                .read(cx)
                .remote()
                .and_then(|host| match &self.store.read(cx).conn {
                    ConnState::Connected => None,
                    ConnState::Connecting => Some((format!("Connecting to {host}…"), None)),
                    ConnState::Disconnected(why) => Some((why.clone(), Some(host.to_owned()))),
                });

        let header_title = selected.as_ref().and_then(|t| {
            let model = t.read(cx).model.as_ref()?;
            let store = self.store.read(cx);
            let mut projects = store.workspace.projects.iter();
            let project = projects.find(|p| p.id == model.thread.project_id)?.clone();
            Some((project, model.thread.without_commands()))
        });

        // Until the conversation's width is first measured (a window's first
        // frame) whether the card fits isn't known: leave the slide unstarted
        // so the card is simply there once it is, not sliding in (and the
        // conversation easing aside) as the window opens.
        self.details_amount = if self.details_room.get() > 0. {
            // What it tells of a thread, a project's page says itself.
            let open = self.details_open && self.can_dock() && !self.sides.on_project;
            self.details_slide.update(open, window, cx)
        } else {
            0.
        };
        self.details_inset = 0.;
        self.details_float = false;
        let there = self.place_page(window, cx);
        let is_new_project = there.is_none()
            && (selected.as_ref()).is_some_and(|thread| self.is_new_project(thread.read(cx)));
        let body = match selected {
            _ if inbox_open => {
                let store = self.store.clone();
                self.inbox_page
                    .get_or_insert_with(|| cx.new(|_| crate::inbox::InboxPage::new(store)))
                    .clone()
                    .into_any_element()
            }
            _ if board_open => {
                let store = self.store.clone();
                self.board_page
                    .get_or_insert_with(|| cx.new(|_| crate::board::BoardPage::new(store)))
                    .clone()
                    .into_any_element()
            }
            _ if artifacts_open => self.library(window, cx).into_any_element(),
            _ if automations_open => {
                let store = self.store.clone();
                self.automations_page
                    .get_or_insert_with(|| {
                        cx.new(|_| crate::automations::AutomationsPage::new(store))
                    })
                    .clone()
                    .into_any_element()
            }
            _ if let Some(page) = &there => {
                self.welcomed = false;
                page.clone().into_any_element()
            }
            Some(thread) => {
                self.welcomed = false;
                self.first_start = None;
                self.render_panes(thread, &p, window, cx)
            }
            None => self.render_welcome(cx),
        };
        let body = self.with_details_dock(body, window, cx);
        // A phone: the sidebar is the whole screen, sliding the conversation
        // aside (not squeezing it), and closes once something is picked.
        let width = f32::from(window.viewport_size().width);
        let phone = is_phone(width);
        self.sidebar_width = if phone { width } else { SIDEBAR_WIDTH };
        let shown = (
            self.store.read(cx).selected.clone(),
            self.store.read(cx).place_shown().cloned(),
            [automations_open, inbox_open, board_open, artifacts_open],
        );
        // (Or opened on one: straight to the thread it was on.)
        let picked = match &self.shown {
            Some(before) => *before != shown,
            None => shown.0.is_some() || shown.1.is_some(),
        };
        if phone && picked {
            self.sidebar_open = false;
        }
        self.shown = Some(shown);
        // In half a window the sidebar makes room by itself, and comes back
        // with the width.
        if width < SIDEBAR_WINDOW {
            if self.tucked.is_none() {
                self.tucked = Some(std::mem::take(&mut self.sidebar_open));
            }
        } else if let Some(before) = self.tucked.take() {
            self.sidebar_open |= before;
        }
        self.follows_rows(window, cx);
        let side = self.sidebar_slide.update(self.sidebar_open, window, cx);
        self.sidebar_amount = side;
        // What the conversation and the side panel have to share. (A phone
        // has no room for a frame.)
        let edges = if phone { 0. } else { 2. * frame::EDGE };
        let room = if phone {
            width
        } else {
            width - edges - SIDEBAR_WIDTH * side
        };
        // Not enough for both at a usable width: the panel takes the
        // conversation's place, as when it is asked to fill the window,
        // rather than squeeze the conversation to a sliver.
        // A project's list or thread lies over its chat before that.
        let list = self.sides.on_project && !phone && !self.panel.read(cx).shows_made(cx);
        let cramped = match (list, self.sides.on_project) {
            (true, _) => room < 2. * project_hero::LEAST,
            (false, true) => width < sides::MADE_WINDOW || room < sides::MADE_ROOM,
            (false, false) => room < CONVERSATION_MIN + PANEL_FLOOR,
        };
        // (Beside several chats it would take the place of one.)
        let panes = self.store.read(cx).layout.len().max(1) as f32;
        let all_panes = room < panes * PANE_MIN_W + sides::SNUG;
        self.sides.cramped = cramped || (panes > 1. && all_panes);
        let show_panel = self.sides.is_out() && header_title.is_some();
        let lies_over = list && width < sides::NARROW && panes <= 1.;
        let show_dock = self.dock_open && header_title.is_some();
        if show_dock && self.panel.read(cx).dock_len(cx) == 0 {
            // A thread picked with the dock open gets a shell of its own.
            self.panel
                .update(cx, |p, cx| p.ensure_docked(false, window, cx));
        }
        let maximized = show_panel && (cramped || self.panel.read(cx).maximized);
        // Another kind of page comes with its panel as it is.
        if std::mem::take(&mut self.sides.turned) {
            self.panel_slide = Slide::default();
        }
        let panel_amount = (self.panel_slide).update(show_panel && !maximized, window, cx);
        self.is_back(panel_amount);
        let panel_sliding = panel_amount > 0. && panel_amount < 1.;
        // Beside the conversation the panel goes up to the window's edge,
        // and the terminals stand under it.
        let beside = panel_amount > 0.;
        let (dock_open, corner) = (self.dock_open, self.corner_width(cx));
        self.panel.update(cx, |panel, _| {
            panel.cramped = cramped;
            panel.corner = beside.then_some(corner);
            panel.dock_open = dock_open;
        });
        // A project's thread that is open there stands over the list.
        let over = self.beside(cx).filter(|_| show_panel);
        let covers_chat = maximized && self.sides.on_project;
        if (self.store.read(cx)).note_beside(over.is_some(), covers_chat) {
            // What happened there meanwhile is on the screen now.
            let store = self.store.clone();
            cx.defer(move |cx| store.update(cx, |s, cx| s.see_shown(cx)));
        }
        let over = over.map(|thread| {
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom_0()
                .top(px(crate::panel::strip_height(beside)))
                .child(self.render_beside(thread, &p, window, cx))
        });
        let (body, panel) = {
            let panel = match over {
                Some(over) => div()
                    .size_full()
                    .relative()
                    .child(self.panel.clone())
                    .child(over)
                    .into_any_element(),
                None => self.panel.clone().into_any_element(),
            };
            if show_panel {
                let panel = self.with_terminal_dock(panel, show_dock, &p, window, cx);
                (body, panel)
            } else {
                (
                    self.with_terminal_dock(body, show_dock, &p, window, cx),
                    panel,
                )
            }
        };
        // The conversation keeps its width: the panel is as wide as what
        // is left allows, whether it is being dragged or was left wide in
        // a window that has since shrunk. In a tight window that is less
        // than the panel would otherwise go down to.
        let is_wide = self.sides.on_project && self.panel.read(cx).shows_made(cx);
        // (A sidebar on its way doesn't count: the panel would jump half-way.)
        let sidebar = if self.sidebar_open && !phone {
            SIDEBAR_WIDTH
        } else {
            0.
        };
        let settled = width - edges - sidebar;
        let project_sides = self.sides.on_project.then(|| {
            let chosen = self.store.read(cx).beside.width;
            sides::on_a_project(settled, chosen, is_wide)
        });
        let (panel_name, panel_min, panel_max) = match &project_sides {
            Some(own) => {
                // (A box's room if there is any: it moves aside.)
                let left = match lies_over {
                    true => (settled / 2.).min(project_hero::EASY),
                    false => sides::PROJECT_CHAT_MIN,
                };
                let max = (room - left).max(PANEL_FLOOR);
                let max = max.min(own.most);
                (own.name, max.min(own.least), max)
            }
            None => {
                let max = (room - CONVERSATION_MIN).max(PANEL_FLOOR);
                (self.side_name(), max.min(PANEL_MIN), max)
            }
        };
        if show_panel && !maximized {
            let first = project_sides.map_or_else(|| default_panel_width(room), |own| own.first);
            self.sides.named(panel_name, first);
            self.sets_aside(room);
            self.sides.fit(panel_min, panel_max);
        }
        // Where it lies over the chat, the message box makes room for it.
        let covered = match lies_over && !maximized {
            true => project_hero::covered(room, self.sides.width.get(), panel_amount),
            false => 0.,
        };
        self.sides.covers.set(covered);
        let corner = self.corner(header_title.is_some(), &p, cx);
        let header = match &there {
            Some(page) => self.place_header(page, room, &p, window, cx),
            None => self.render_header(header_title, beside, &p, window, cx),
        };
        self.move_machines(window, cx);
        let sidebar = (side > 0.).then(|| {
            div()
                .flex_none()
                .h_full()
                .w(px(self.sidebar_width * side))
                .overflow_hidden()
                .child(self.render_sidebar(phone, &p, window, cx))
        });
        if self.asks_to_connect.is_none() && self.needs_allow_view(cx) {
            let store = self.store.clone();
            self.asks_to_connect = Some(cx.new(|cx| crate::settings::AllowView::new(&store, cx)));
        } else if self.asks_to_connect.is_some() && !self.needs_allow_view(cx) {
            self.asks_to_connect = None;
        }
        if self.deleting.is_none()
            && (crate::reader::is_on(window) || !self.store.read(cx).gone().is_empty())
        {
            self.ensure_deleting(window, cx);
        } else if !crate::reader::is_on(window)
            && self.store.read(cx).gone().is_empty()
            && self.deleting.as_ref().is_some_and(|d| d.read(cx).is_idle())
        {
            self.deleting = None;
        }
        let asks_to_connect = self.asks_to_connect.clone();
        let deleting = self.deleting.clone();
        let top = v_flex()
            .flex_none()
            .w_full()
            .child(header)
            .when_some(remote_banner, |d, (text, failed)| {
                d.child(
                    h_flex()
                        .justify_center()
                        .gap_2()
                        .px_4()
                        .py_1p5()
                        .bg(p.warning_soft)
                        .text_xs()
                        .text_color(p.warning)
                        .when(failed.is_none(), |d| {
                            d.child(Spinner::new().xsmall().color(p.warning))
                        })
                        .child(div().min_w_0().child(text))
                        .when(failed.is_some(), |d| {
                            d.child(
                                buttons::soft("remote-retry")
                                    .low()
                                    .label("Try again")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.store.update(cx, |s, cx| s.retry_now(cx))
                                    })),
                            )
                        }),
                )
            })
            .when(
                disconnected && self.store.read(cx).remote().is_none(),
                |d| {
                    d.child(
                        h_flex()
                            .justify_center()
                            .gap_2()
                            .py_1p5()
                            .bg(p.warning_soft)
                            .text_xs()
                            .text_color(p.warning)
                            .child(Spinner::new().xsmall().color(p.warning))
                            .child("Lost connection to aere-agentsd — reconnecting…"),
                    )
                },
            );
        let (top, mut body_slot) = if maximized {
            (Some(top), None)
        } else {
            let page = self.place.page();
            let body = div()
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                // (Before the first message its words and all of it.)
                .when(is_new_project, |d| d.pr(px(covered)))
                .child(page)
                .child(body)
                .children(self.zoom_card(&p, cx));
            (None, Some(v_flex().size_full().child(top).child(body)))
        };
        let mut panel_slot = Some(panel);
        let panel_width = self.sides.width.clone();
        let keeps_width = self.sides.on_project && !is_wide;
        let conversation_min = match self.sides.on_project {
            true => sides::PROJECT_CHAT_MIN.min((room - panel_min).max(0.)),
            false => CONVERSATION_MIN,
        };

        v_flex()
            .key_context(CONTEXT)
            // Inside the context, so its keys and actions are the window's,
            // but on nothing a click can land on: `track_focus` takes every
            // press under it, which would keep text from being selected.
            .child(div().absolute().size_0().track_focus(&self.focus))
            .child(self.takes_sidebar_keys(cx))
            // Esc lets go of threads picked together in the sidebar.
            // (`StopFromChat` comes before.)
            .on_key_down(cx.listener(|this, e: &gpui_kit::KeyDownEvent, window, cx| {
                if e.keystroke.key != "escape" || e.keystroke.modifiers.modified() {
                    return;
                }
                if this.is_picking || !this.multi.is_empty() {
                    this.ends_picking();
                    cx.notify();
                } else if this.escapes_on_project(window, cx) || this.escape(window, cx) {
                    cx.stop_propagation();
                }
            }))
            .on_action(
                cx.listener(|this, _: &CloseInnermost, window, cx| {
                    this.close_innermost(window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &ReopenChat, _, cx| {
                this.store.update(cx, |s, cx| s.reopen_chat(cx))
            }))
            .on_action(cx.listener(|this, _: &Back, window, cx| {
                if !this.go_back(window, cx) {
                    cx.propagate();
                }
            }))
            .on_action(
                cx.listener(|_, _: &CloseWindow, window, cx| crate::windows::close(window, cx)),
            )
            .on_action(cx.listener(|this, _: &ToggleProjectPanel, window, cx| {
                this.toggle_project_panel(window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &SearchProject, window, cx| this.search_project(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &GoToSidebar, window, cx| this.go_to_sidebar(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &ChatActualSize, _, cx| this.zoom_chats(Step::Actual, cx)),
            )
            .on_action(cx.listener(|this, _: &ChatZoomIn, _, cx| this.zoom_chats(Step::In, cx)))
            .on_action(cx.listener(|this, _: &ChatZoomOut, _, cx| this.zoom_chats(Step::Out, cx)))
            .on_action(cx.listener(|this, _: &AskAgent, _, cx| this.ask_agent(cx)))
            .on_action(cx.listener(|this, _: &NewThread, _, cx| this.new_thread(None, None, cx)))
            .on_action(cx.listener(|this, _: &NewChat, _, cx| {
                this.store.update(cx, |s, cx| s.new_chat(None, cx))
            }))
            .on_action(cx.listener(|this, _: &Interrupt, window, cx| this.interrupt(window, cx)))
            .on_action(
                cx.listener(|this, _: &message_box::StopFromChat, window, cx| {
                    this.stop_from_chat(window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| {
                this.sidebar_open = !this.sidebar_open;
                cx.notify();
            }))
            .on_action(cx.listener(|_, _: &ToggleTheme, _, cx| theme::toggle_mode(cx)))
            .on_action(cx.listener(|this, _: &OpenSettings, _, cx| this.open_settings(cx)))
            .on_action(cx.listener(|this, _: &NewProject, window, cx| {
                this.new_project(Vec::new(), None, window, cx)
            }))
            .on_action(cx.listener(|this, _: &AddProject, window, cx| {
                crate::new_in::open_sources(cx.entity(), &this.store, window, cx)
            }))
            .on_action(cx.listener(|_, _: &About, window, cx| show_about(window, cx)))
            .on_action(cx.listener(|_, _: &ReportABug, window, cx| {
                crate::help::open(crate::help::Topic::ReportBug, window, cx)
            }))
            .on_action(cx.listener(|_, _: &ShowTips, window, cx| {
                crate::help::open(crate::help::Topic::Tips, window, cx)
            }))
            .on_action(cx.listener(|_, _: &LearnAere, window, cx| {
                crate::help::open(crate::help::Topic::Learn, window, cx)
            }))
            .on_action(cx.listener(|this, _: &OpenPalette, window, cx| {
                crate::palette::open(cx.entity(), &this.store, window, cx)
            }))
            .on_action(cx.listener(|this, _: &OpenInbox, _, cx| this.open_inbox(cx)))
            .on_action(
                cx.listener(|this, _: &OpenIssues, window, cx| this.open_issue_picker(window, cx)),
            )
            .on_action(cx.listener(|this, _: &OpenPromptLibrary, window, cx| {
                this.open_prompt_library(false, window, cx)
            }))
            .on_action(cx.listener(|this, _: &OpenBoard, _, cx| this.open_board(cx)))
            .on_action(cx.listener(|this, _: &OpenBtw, window, cx| this.open_btw(None, window, cx)))
            .on_action(cx.listener(|this, _: &OpenContextInspector, window, cx| {
                this.open_context_inspector(window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &QuoteSelection, window, cx| {
                    this.quote_selection(window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &Dictate, window, cx| this.dictate_action(window, cx)))
            // Hold to talk ends when what was held is let go.
            .on_key_up(cx.listener(|this, e: &gpui_kit::KeyUpEvent, window, cx| {
                this.dictation_key_up(&e.keystroke, window, cx)
            }))
            .on_modifiers_changed(cx.listener(
                |this, e: &gpui_kit::ModifiersChangedEvent, window, cx| {
                    this.dictation_modifiers(&e.modifiers, window, cx)
                },
            ))
            .capture_any_mouse_up(cx.listener(|this, _: &gpui_kit::MouseUpEvent, window, cx| {
                this.press_is_over(cx);
                this.dictation_mouse_up(window, cx)
            }))
            .on_action(
                cx.listener(|_, _: &ConnectToComputer, window, cx| crate::remote::open(window, cx)),
            )
            .on_action(cx.listener(|_, _: &NewWindow, _, cx| {
                crate::windows::open(None, crate::windows::Placement::Window, cx);
            }))
            .on_action(cx.listener(|this, _: &NewTab, _, cx| this.new_pane(cx)))
            .on_action(cx.listener(|this, _: &FindInThread, window, cx| this.open_find(window, cx)))
            // The same keys in a text field (the composer) are its Search,
            // which a field that can't search hands on.
            .on_action(
                cx.listener(|this, _: &gpui_kit::component::input::Search, window, cx| {
                    this.open_find(window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &FocusSearch, window, cx| this.open_search(window, cx)),
            )
            .on_action(cx.listener(|this, _: &TogglePanel, window, cx| {
                this.toggle_panel(window, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ShowFiles, w, cx| this.show_tab(Tab::Files, w, cx)))
            .on_action(
                cx.listener(|this, _: &ShowChanges, w, cx| this.show_tab(Tab::Changes, w, cx)),
            )
            .on_action(
                cx.listener(|this, _: &ShowTerminal, w, cx| this.show_tab(Tab::Terminal, w, cx)),
            )
            .on_action(cx.listener(|this, _: &ToggleTerminal, w, cx| this.toggle_terminal(w, cx)))
            .on_action(
                cx.listener(|this, _: &ShowBrowser, w, cx| this.show_tab(Tab::Browser, w, cx)),
            )
            .on_action(cx.listener(|this, _: &ShowDevice, w, cx| this.show_tab(Tab::Device, w, cx)))
            .map(|d| match on_screen(window) {
                // A phone's keyboard covers the page's lower part (the
                // browser shrinks only what is visible): keep the window
                // to what is left, so the composer sits above the keys.
                Some(visible) => d
                    .absolute()
                    .left(visible.origin.x)
                    .top(visible.origin.y)
                    .w(visible.size.width)
                    .h(visible.size.height),
                None => d.size_full(),
            })
            .bg(if phone { p.page } else { p.frame })
            .text_color(p.foreground)
            .child(crate::title_bar::mover())
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .overflow_hidden()
                    .when(!phone, |d| {
                        d.p(px(frame::EDGE))
                            .child(frame::under(SIDEBAR_WIDTH * side, &p))
                    })
                    .children(sidebar)
                    .child(
                        v_flex()
                            .map(|d| {
                                // On a phone it keeps its width as the sidebar
                                // pushes it off the screen.
                                if phone {
                                    d.flex_none().w(px(width))
                                } else {
                                    d.flex_1().min_w_0()
                                }
                            })
                            .h_full()
                            .relative()
                            .children(top)
                            .when(maximized, |d| {
                                d.child(
                                    div()
                                        .flex_1()
                                        .min_h_0()
                                        .w_full()
                                        .children(panel_slot.take()),
                                )
                            })
                            .when(!maximized && lies_over, |d| {
                                let width = self.sides.width.get();
                                let panel = h_flex()
                                    .absolute()
                                    .top_0()
                                    .bottom_0()
                                    .right(px((panel_amount - 1.) * (width + ink::SHADOW)))
                                    .occlude()
                                    .child(ink::edge_shadow(&p))
                                    .child(
                                        div()
                                            .debug_selector(|| "side panel".into())
                                            .relative()
                                            .h_full()
                                            .w(px(width))
                                            .bg(p.background)
                                            .border_l_1()
                                            .border_color(p.foreground)
                                            .children(panel_slot.take()),
                                    );
                                d.child(
                                    div()
                                        .relative()
                                        .flex_1()
                                        .min_h_0()
                                        .w_full()
                                        .overflow_hidden()
                                        .children(body_slot.take())
                                        .when(panel_amount > 0., |d| d.child(panel)),
                                )
                            })
                            .when(!maximized && !lies_over && panel_sliding, |d| {
                                // Mid-slide: a plain row at the panel's width.
                                let shown = self.sides.width.get() * panel_amount;
                                // A web page is a native view (or the picture of
                                // one): nothing can clip it, so it is made as
                                // narrow as what shows. Everything else keeps
                                // the panel's full width and is cut off at the
                                // edge, as the dock is. Squeezed, a terminal was
                                // told a new width on every frame of the slide,
                                // and left two columns wide once the panel had
                                // shut: whatever a program printed until it
                                // opened again was wrapped at two.
                                let squeezed =
                                    self.panel.read(cx).active_tab(cx) == Some(Tab::Browser);
                                let panel = if squeezed {
                                    div()
                                        .flex_none()
                                        .h_full()
                                        .w(px(shown))
                                        .overflow_hidden()
                                        .border_l_1()
                                        .border_color(p.border)
                                        .children(panel_slot.take())
                                } else {
                                    div()
                                        .flex_none()
                                        .h_full()
                                        .w(px(shown))
                                        .overflow_hidden()
                                        .child(
                                            div()
                                                .flex_none()
                                                .h_full()
                                                .w(px(self.sides.width.get()))
                                                .border_l_1()
                                                .border_color(p.border)
                                                .children(panel_slot.take()),
                                        )
                                };
                                d.child(
                                    h_flex()
                                        .flex_1()
                                        .min_h_0()
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .h_full()
                                                .children(body_slot.take()),
                                        )
                                        .child(panel),
                                )
                            })
                            .when(!maximized && !lies_over && !panel_sliding, |d| {
                                // A box holding exactly the room under the header:
                                // the group is "100% tall", and would otherwise
                                // count the header too (and grow with tall content),
                                // pushing the bottom of the panel off the window.
                                d.child(
                                    div().flex_1().min_h_0().w_full().child(
                                        // (Which remembers its width by this name.)
                                        h_resizable(panel_name)
                                            .on_resize(cx.listener(|this, state, _, cx| {
                                                this.panel_was_dragged(state, cx)
                                            }))
                                            .child(
                                                resizable_panel()
                                                    // Beside the panel, the
                                                    // conversation keeps a width
                                                    // it can be read and written
                                                    // at; alone, it has the lot.
                                                    .when(show_panel, |d| {
                                                        d.size_range(
                                                            px(conversation_min)..px(100_000.),
                                                        )
                                                    })
                                                    .children(body_slot.take()),
                                            )
                                            .child(
                                                resizable_panel()
                                                    .size(px(self.sides.width.get()))
                                                    .size_range(px(panel_min)..px(panel_max))
                                                    // (An artifact keeps its share.)
                                                    .when(keeps_width, |d| d.fixed())
                                                    .visible(show_panel)
                                                    .child(
                                                        div()
                                                            .debug_selector(|| "side panel".into())
                                                            .size_full()
                                                            .relative()
                                                            .border_l_1()
                                                            .border_color(p.border)
                                                            .children(panel_slot.take())
                                                            .child(
                                                                gpui_kit::canvas(
                                                                    move |bounds, _, _| {
                                                                        // (Its edge, a pixel, is outside of this.)
                                                                        panel_width.set(
                                                                            f32::from(
                                                                                bounds.size.width,
                                                                            ) + 1.,
                                                                        );
                                                                    },
                                                                    |_, _, _, _| {},
                                                                )
                                                                .absolute()
                                                                .size_full(),
                                                            ),
                                                    ),
                                            ),
                                    ),
                                )
                            })
                            .child(corner),
                    )
                    .when(!phone, |d| d.child(frame::over(SIDEBAR_WIDTH * side, &p)))
                    // The window's edge is a title bar as well.
                    .when(title_bar::DRAWS_CONTROLS || title_bar::OWNS_DRAG, |d| {
                        let edge = div()
                            .id("window-edge")
                            .absolute()
                            .top_0()
                            .left_0()
                            .right_0()
                            .h(px(frame::EDGE))
                            .on_click(titlebar_double_click)
                            .moves_window();
                        d.child(edge)
                    })
                    // The window's buttons reach into the corner.
                    .when(title_bar::DRAWS_CONTROLS, |d| {
                        let controls = h_flex()
                            .absolute()
                            .top_0()
                            .right_0()
                            .h(px(HEADER_HEIGHT))
                            .children(title_bar::controls(window, &p));
                        d.child(controls)
                    })
                    // They stay where they are when the sidebar goes, but for
                    // the page's strip being higher than its own.
                    .when(window_buttons::DRAWN, |d| {
                        let strip = HEADER_HEIGHT + (sidebar::TOP - HEADER_HEIGHT) * side;
                        // (Over all else, dialogs too, as the system's own are.)
                        let buttons = h_flex()
                            .absolute()
                            .left(px(frame::EDGE + sidebar::MARGIN))
                            .top(px(frame::EDGE))
                            .h(px(strip))
                            .child(window_buttons::buttons(&p, window));
                        d.child(gpui_kit::deferred(buttons).with_priority(window_buttons::OVER))
                    }),
            )
            // Where there is one window only (a browser tab): settings and
            // menus that otherwise get a window of their own.
            .children(crate::settings::overlay(cx))
            .children(crate::details::overlay(window, cx))
            .children(loft_browser::menu::overlay(window, cx))
            .children(asks_to_connect)
            .children(deleting)
            .children(told)
    }
}

fn show_about(window: &mut Window, cx: &mut gpui_kit::App) {
    use gpui_kit::component::WindowExt as _;
    let p = Palette::of(cx);
    window.open_dialog(cx, move |dialog, _, _| {
        let dialog = dialog.centered();
        dialog.child(
            v_flex()
                .items_center()
                .gap_2()
                .py_4()
                .child(crate::brand::app_icon(px(96.)))
                .child(
                    div()
                        .text_xl()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Aere Agents"),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(p.muted_foreground)
                        .child(format!("Version {}", crate::brand::VERSION)),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(p.muted_foreground)
                        .child("Run coding agents side by side — natively."),
                )
                .child(
                    div()
                        .pt_2()
                        .text_xs()
                        .text_color(p.faint_foreground)
                        .child("GPL-3.0 · github.com/sskarz/aere-agents"),
                ),
        )
    });
}

// -- small building blocks -------------------------------------------------------

type ClickHandler = Box<dyn Fn(&gpui_kit::ClickEvent, &mut Window, &mut gpui_kit::App) + 'static>;

fn icon_button(
    id: impl Into<SharedString>,
    name: &'static str,
    icon: IconName,
    p: &Palette,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut gpui_kit::App) + 'static,
) -> AnyElement {
    let handler: ClickHandler = Box::new(on_click);
    let id = id.into();
    div()
        .debug_selector(|| id.to_string())
        .id(ElementId::Name(id.clone()))
        .size(px(30.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(7.))
        .text_color(p.foreground)
        .cursor_pointer()
        .hover(|d| d.bg(p.hover))
        .child(Icon::new(icon).size(px(16.)))
        .claims_press()
        .says(name)
        .on_click(move |e, w, cx| handler(e, w, cx))
        .into_any_element()
}

/// Double-clicking our drawn title bar does what macOS is set to do
/// (zoom or minimize), like a native title bar. Not on the controls in it:
/// a double-click there is two presses of that control.
pub(crate) fn titlebar_double_click(
    event: &gpui_kit::ClickEvent,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) {
    // A double-click on the title's text selects a word, as in any text.
    let on_text = gpui_kit::base::TextSelection::is_selectable_at(event.position(), window, cx);
    if event.click_count() == 2 && !crate::title_bar::was_claimed(cx) && !on_text {
        window.titlebar_double_click();
    }
}

fn toggle_button(
    id: &'static str,
    name: &'static str,
    icon: IconName,
    on: bool,
    p: &Palette,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut gpui_kit::App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .debug_selector(|| id.into())
        .size(px(30.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(7.))
        .cursor_pointer()
        .text_color(p.foreground)
        .when(on, |d| d.bg(p.selected))
        .when(!on, |d| d.hover(|d| d.bg(p.hover)))
        .child(Icon::new(icon).size(px(16.)))
        .claims_press()
        .says(name)
        .aria_expanded(on)
        .on_click(on_click)
        .into_any_element()
}

/// The one thing to press beside the message: send it. ([`crate::buttons::stop`] stops the agent.)
fn round_button(
    id: &'static str,
    sign: impl IntoElement,
    p: &Palette,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut gpui_kit::App) + 'static,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let button = div().id(id);
    #[cfg(all(test, feature = "test-support"))]
    let button = button.debug_selector(|| id.into());
    button
        .flex_none()
        .size(px(34.))
        .rounded_full()
        .bg(p.foreground)
        .text_color(p.background)
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|d| d.opacity(0.85))
        .child(sign)
        .claims_press()
        .says("Send")
        .on_click(on_click)
}

/// Messages waiting for the current turn to end, each removable.
pub(crate) fn mode_label(mode: Option<loft_protocol::PermissionMode>) -> &'static str {
    use loft_protocol::PermissionMode::*;
    match mode {
        None => "The agent\u{2019}s own default",
        Some(ReadOnly) => "Plan",
        Some(AskAll) => "Manual",
        Some(AcceptEdits) => "Accept edits",
        Some(Auto) => "Auto",
        Some(FullAccess) => "Full access",
    }
}

fn now_ms() -> i64 {
    web_time::SystemTime::now()
        .duration_since(web_time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// `claude-opus-5-5` → `Opus 5.5`.
/// The toast saying a newer release of an agent is out.
struct UpdateToast;

/// Which window shows each agent's [`UpdateToast`].
#[derive(Default)]
struct UpdateToasts(HashMap<String, gpui_kit::AnyWindowHandle>);
impl gpui_kit::Global for UpdateToasts {}

/// Close the "newer release" toast for `harness` (an update has started),
/// whichever window shows it.
pub fn close_update_toast(harness: &HarnessId, cx: &mut gpui_kit::App) {
    let Some(handle) = cx
        .try_global::<UpdateToasts>()
        .and_then(|t| t.0.get(harness.as_str()).copied())
    else {
        return;
    };
    let key = SharedString::from(harness.as_str().to_owned());
    // Deferred: the caller may be inside that window's own update.
    cx.defer(move |cx| {
        let _ = handle.update(cx, |_, window, cx| {
            use gpui_kit::component::WindowExt as _;
            window.remove_notification1::<UpdateToast>(key, cx);
        });
    });
}

pub fn harness_name(h: &HarnessId) -> &'static str {
    match h.as_str() {
        HarnessId::CLAUDE => "Claude Code",
        HarnessId::CODEX => "Codex",
        HarnessId::OPENCODE => "OpenCode",
        HarnessId::ANTIGRAVITY => "Antigravity",
        HarnessId::KIRO => "Kiro",
        HarnessId::COPILOT => "Copilot",
        HarnessId::FAKE => "Echo",
        _ => "Agent",
    }
}

/// What the agent asks, when a message to it is the answer.
fn question_in(model: &loft_client::model::ThreadModel) -> Option<&loft_protocol::RuntimeRequest> {
    let harness = &model.thread.harness;
    let asked = model.only_open_request()?;
    let is_it = asked.takes_a_message(harness)
        && !(model.thread.is_coordinator() && crate::project::cards::has_a_threads_question(model));
    is_it.then_some(asked)
}

/// What the empty box says: the agent's suggested next message while the
/// thread is idle (Tab takes it), else what a message does now.
fn composer_placeholder(
    model: &loft_client::model::ThreadModel,
    project: Option<String>,
    sends_immediately: bool,
    is_beside: bool,
) -> String {
    let says = message_box::Says {
        suggestion: suggestion(&model.thread),
        asks_in_words: question_in(model).is_some(),
        sends_immediately,
        project,
        is_beside,
        now_ms: now_ms(),
    };
    message_box::placeholder(model, says)
}

/// The suggested next message, while it can be taken (nothing running).
fn suggestion(thread: &loft_protocol::Thread) -> Option<&str> {
    thread
        .suggestion
        .as_deref()
        // (An agent offers no command: Tab and Return would run it.)
        .filter(|text| !text.trim_start().starts_with('/'))
        .filter(|_| thread.status == loft_protocol::ThreadStatus::Idle)
}

/// `AERE_AGENTS_DEV_TAB` (screenshots/tests; the old `AGENTLOFT_DEV_TAB` too):
/// applied by the first window only, so hooks that open windows don't cascade.
fn take_dev_tab() -> Option<String> {
    static TAKEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if TAKEN.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return None;
    }
    loft_config::env_string("DEV_TAB").filter(|v| !v.is_empty())
}

/// How long the sidebars take to slide open or shut.
const SLIDE: std::time::Duration = std::time::Duration::from_millis(180);

/// A sidebar's slide: 0 = shut, 1 = open, eased in between.
#[derive(Default)]
pub(crate) struct Slide {
    open: bool,
    seen: bool,
    started: Option<web_time::Instant>,
}

impl Slide {
    /// Follow `open`, returning how far open to draw it (asks for frames
    /// while moving). The first call just takes the state, unanimated, and
    /// so does every one where the system asks for less motion.
    pub(crate) fn update(&mut self, open: bool, window: &mut Window, cx: &App) -> f32 {
        let time = cx.background_executor().now();
        if !self.seen || cx.reduce_motion() {
            (self.seen, self.open, self.started) = (true, open, None);
        } else if open != self.open {
            // Reversing mid-way starts from where it is.
            let now = self.linear(time);
            let from = if open { now } else { 1. - now };
            self.open = open;
            self.started = Some(time - SLIDE.mul_f32(from));
        }
        let t = self.linear_progress(time);
        if t < 1. {
            window.request_animation_frame();
        } else {
            self.started = None;
        }
        let eased = 1. - (1. - t).powi(3);
        if self.open { eased } else { 1. - eased }
    }

    /// Progress of the current move, 0..1 (1 when still).
    fn linear_progress(&self, now: web_time::Instant) -> f32 {
        self.started
            .map(|t| (now.saturating_duration_since(t).as_secs_f32() / SLIDE.as_secs_f32()).min(1.))
            .unwrap_or(1.)
    }

    /// How open it is, before easing.
    fn linear(&self, now: web_time::Instant) -> f32 {
        let t = self.linear_progress(now);
        if self.open { t } else { 1. - t }
    }
}

/// Narrowest and shortest a pane may be: how many fit decides the grid.
const PANE_MIN_W: f32 = 340.;
const PANE_MIN_H: f32 = 320.;
/// Most panes a window shows.
const MAX_PANES: usize = 8;

/// How many columns of panes fit in `room`, a docked details card `card`
/// wide included. The card takes a column's room beside several panes but
/// floats over a single one, so the panes' own width follows from their
/// number: counting by it went back and forth between one pane and two at
/// every frame. Two that fit without the card stay, a little narrower.
fn pane_cols(room: f32, card: f32) -> usize {
    let fit = |w: f32| (w / PANE_MIN_W).floor().max(0.) as usize;
    fit(room - card).max(fit(room).min(2)).clamp(1, MAX_PANES)
}

/// The mini browser's picture size, and the whole card's (borders and
/// title bar included).
const PREVIEW_W: f32 = 340.;
const PREVIEW_H: f32 = 212.;
const PREVIEW_CARD_W: f32 = PREVIEW_W + 2.;
const PREVIEW_CARD_H: f32 = PREVIEW_H + 30. + 1. + 2.;

/// `at` (the mini browser's distance from the right and bottom edges) kept
/// so the card stays whole inside `room`. An unknown room keeps it as is.
fn keep_preview_in(
    at: gpui_kit::Point<gpui_kit::Pixels>,
    room: gpui_kit::Size<gpui_kit::Pixels>,
    card: gpui_kit::Size<gpui_kit::Pixels>,
) -> gpui_kit::Point<gpui_kit::Pixels> {
    if room.width <= px(0.) || room.height <= px(0.) {
        return at;
    }
    let max_x = (room.width - card.width).max(px(0.));
    let max_y = (room.height - card.height).max(px(0.));
    gpui_kit::point(at.x.clamp(px(0.), max_x), at.y.clamp(px(0.), max_y))
}

/// The mini browser being dragged by its title bar (nothing is drawn under
/// the pointer: the card itself moves). `grab` is where in the bar it was
/// picked up.
#[derive(Clone)]
pub(crate) struct DraggedPreview {
    grab: std::rc::Rc<std::cell::Cell<gpui_kit::Point<gpui_kit::Pixels>>>,
    /// The card's size, border included.
    card: gpui_kit::Size<gpui_kit::Pixels>,
    /// The floating device, not the mini browser.
    device: bool,
}

impl DraggedPreview {
    fn new(card: gpui_kit::Size<gpui_kit::Pixels>, device: bool) -> Self {
        Self {
            grab: Default::default(),
            card,
            device,
        }
    }
}

/// The mini browser's size, border included.
fn preview_card() -> gpui_kit::Size<gpui_kit::Pixels> {
    gpui_kit::size(px(PREVIEW_CARD_W), px(PREVIEW_CARD_H))
}

impl Render for DraggedPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui_kit::Empty
    }
}

/// A thread being dragged (from the sidebar, or a pane's title bar).
#[derive(Clone)]
pub(crate) struct DraggedThread {
    pub id: ThreadId,
    pub title: String,
}

impl Render for DraggedThread {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        h_flex()
            .gap_1p5()
            .items_center()
            .max_w(px(260.))
            .px_3()
            .py_1p5()
            .rounded(px(9.))
            .bg(p.elevated)
            .border_1()
            .border_color(p.accent.opacity(0.6))
            .shadow_lg()
            .text_sm()
            .child(Icon::new(IconName::Columns2).xsmall().text_color(p.accent))
            .child(div().truncate().child(self.title.clone()))
    }
}

/// A queued message being dragged to a new place in line.
#[derive(Clone)]
pub(crate) struct DraggedQueued {
    pub(crate) thread_id: ThreadId,
    pub(crate) id: u64,
    pub(crate) text: String,
}

impl Render for DraggedQueued {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        div()
            .max_w(px(320.))
            .px_3()
            .py_1p5()
            .rounded(px(12.))
            .bg(p.elevated)
            .border_1()
            .border_dashed()
            .border_color(p.accent.opacity(0.6))
            .shadow_lg()
            .text_sm()
            .text_color(p.muted_foreground)
            .child(div().truncate().child(self.text.clone()))
    }
}

/// The terminal dock's first height, and its shortest.
const DOCK_HEIGHT: f32 = 280.;

/// The side panel's narrowest width while there is room to spare.
const PANEL_MIN: f32 = 340.;

/// The narrowest the side panel gets when the window is tight: it gives
/// way before the conversation does.
const PANEL_FLOOR: f32 = 240.;

/// The conversation's narrowest width beside the side panel: room for the
/// new-thread choices on one line and the composer's row of controls. A
/// window with less than this and [`PANEL_FLOOR`] to share shows the panel
/// alone.
const CONVERSATION_MIN: f32 = 360.;

/// The side panel's first width: a share of the room beside the sidebar, so
/// the conversation keeps most of it. Dragging it wider is remembered.
fn default_panel_width(room: f32) -> f32 {
    (room * 0.4).clamp(PANEL_MIN, 640.)
}

/// The docked details card's width, and the conversation width (with it)
/// needed to dock rather than float.
const DOCK_WIDTH: f32 = 292.;
const DOCK_MIN: f32 = 900.;

/// How far a lone conversation, its column `content` wide at most and
/// centred in `room`, moves aside to clear a `card` wide card at its right
/// edge (with a little gap): nothing while the margin already holds it.
fn details_inset(card: f32, content: f32, room: f32) -> f32 {
    if card <= 0. {
        return 0.;
    }
    // Rows are padded 24 a side, and 12 more keeps clear of the card. The
    // column's right edge is (room − inset + content) / 2.
    (content + 2. * card + 24. - room).clamp(0., card)
}

/// The picture attached with page notes (replaced as notes are added).
const PAGE_NOTES_IMAGE: &str = "page-notes.png";

/// What a page note refers to, in words: "the button “Sign in” (`#login`)".
fn describe_note(note: &loft_protocol::PageNote) -> String {
    if let Some(r) = note.rect {
        let mut out = format!(
            "the area at {}, {} ({} × {} px)",
            r.x as i64, r.y as i64, r.width as i64, r.height as i64
        );
        if !note.label.is_empty() {
            out.push_str(&format!(" showing “{}”", note.label));
        }
        if !note.selector.is_empty() {
            out.push_str(&format!(" (`{}`)", note.selector));
        }
        return out;
    }
    let kind = match note.tag.as_str() {
        "a" => "link",
        "button" => "button",
        "svg" => "icon",
        "img" | "picture" => "image",
        "video" => "video",
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => "heading",
        "p" => "paragraph",
        "input" | "textarea" | "select" => "field",
        "li" => "list item",
        "nav" => "navigation",
        "header" => "header",
        "footer" => "footer",
        "body" | "html" => "page",
        _ => "element",
    };
    if note.label.is_empty() {
        format!("the {kind} `{}`", note.selector)
    } else {
        format!("the {kind} “{}” (`{}`)", note.label, note.selector)
    }
}

/// What the pictures attached for a PDF's notes are called: this, the page
/// number, `.png`.
fn doc_notes_image_prefix(path: &str) -> String {
    let file = path.rsplit('/').next().unwrap_or(path);
    format!("notes-{file}-page-")
}

/// Notes on documents as part of the message, a block per file, numbered
/// like the pins on it. `pictured` names the images going with the message.
fn doc_notes_block(notes: &[(String, crate::panel::docs::DocNote)], pictured: &[&str]) -> String {
    let mut files: Vec<&str> = Vec::new();
    for (path, _) in notes {
        if !files.contains(&path.as_str()) {
            files.push(path);
        }
    }
    let mut blocks = Vec::new();
    for file in files {
        let prefix = doc_notes_image_prefix(file);
        let pages = pictured.iter().filter(|n| n.starts_with(&prefix)).count();
        let mut out = match pages {
            0 => format!("Notes on {file}:"),
            1 => format!(
                "Notes on {file} (the attached picture of the page shows them as numbered pins):"
            ),
            _ => format!(
                "Notes on {file} (the attached pictures of its pages show them as numbered pins):"
            ),
        };
        for (_, n) in notes.iter().filter(|(p, _)| p == file) {
            out.push_str(&format!("\n{}. On {}: {}", n.n, n.what, n.note));
        }
        blocks.push(out);
    }
    blocks.join("\n\n")
}

/// Page notes as part of the message, numbered like the pins on the page.
fn notes_block(notes: &[loft_protocol::PageNote]) -> String {
    let mut pages: Vec<&str> = Vec::new();
    for n in notes {
        if !pages.contains(&n.url.as_str()) {
            pages.push(&n.url);
        }
    }
    let mut out = if pages.len() == 1 {
        format!(
            "Notes on {} (the attached screenshot shows them as numbered pins):",
            pages[0]
        )
    } else {
        "Notes on pages in the browser (the attached screenshot shows the numbered pins):"
            .to_owned()
    };
    for (i, n) in notes.iter().enumerate() {
        let num = if n.n > 0 { n.n as usize } else { i + 1 };
        out.push_str(&format!("\n{num}. On {}", describe_note(n)));
        if pages.len() > 1 {
            out.push_str(&format!(" at {}", n.url));
        }
        out.push_str(&format!(": {}", n.note));
    }
    out
}

/// The full pasted text, in a dialog.
fn show_pasted(text: String, window: &mut Window, cx: &mut gpui_kit::App) {
    use gpui_kit::component::WindowExt as _;

    use gpui_kit::component::dialog::DialogFooter;
    let lines = text.lines().count();
    let size = aere_box::paste::size(text.len() as u64);
    let body = crate::items::plain_markdown(&text);
    window.open_dialog(cx, move |dialog, window, cx| {
        let dialog = dialog.centered();
        let p = Palette::of(cx);
        let copy_text = text.clone();
        dialog
            .w(theme::dialog_width(window, 760.))
            .close_button(false)
            .title(
                h_flex()
                    .justify_between()
                    .gap_2()
                    .child(crate::reader::title(format!(
                        "Pasted text · {lines} lines · {size}"
                    )))
                    .child(
                        buttons::close("pasted-close")
                            .debug_selector(|| "close pasted".into())
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    ),
            )
            .child(
                div()
                    .id("pasted-body")
                    .debug_selector(|| "pasted body".into())
                    .max_h(px(520.))
                    .overflow_y_scroll()
                    .p_3()
                    .rounded(px(10.))
                    .bg(p.muted)
                    .font_family(p.mono.clone())
                    .text_sm()
                    .child(crate::text::markdown("pasted-text", body.clone()).selectable(true)),
            )
            .footer(
                DialogFooter::new().child(h_flex().w_full().justify_end().gap_2().child(
                    buttons::copies(
                        buttons::main("pasted-copy").debug_selector(|| "pasted copy".into()),
                        "pasted-copy",
                        "Copy",
                        move || copy_text.clone(),
                    ),
                )),
            )
    });
}

/// [`tilde`] for a path string.
pub(crate) fn tilde_path_str(path: &str) -> String {
    tilde(path)
}

/// [`tilde`] for a path.
pub(crate) fn tilde_path(path: &std::path::Path) -> String {
    tilde(&path.to_string_lossy())
}

/// `/Users/me/x` → `~/x`. The home is that of the machine the path is on
/// (the daemon's, in a browser).
fn tilde(path: &str) -> String {
    let home = crate::host::user_home();
    // No real home known: nothing to shorten.
    if home.parent().is_none() {
        return path.to_owned();
    }
    match std::path::Path::new(path).strip_prefix(&home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Ok(rest) => format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display()),
        Err(_) => path.to_owned(),
    }
}

/// The header's thread menu: worktree actions and archive.
/// A thread's actions (its sidebar row's ··· button and right-click).
///
/// `rename` makes its title a field, where the thread is listed.
pub(crate) fn thread_menu_items(
    thread: &loft_protocol::Thread,
    store: &Entity<AppStore>,
    rename: impl Fn(ThreadId, &mut Window, &mut App) + Clone + 'static,
) -> impl Fn(
    gpui_kit::component::menu::PopupMenu,
    &mut Window,
    &mut Context<gpui_kit::component::menu::PopupMenu>,
) -> gpui_kit::component::menu::PopupMenu
+ 'static {
    use gpui_kit::component::menu::PopupMenuItem;
    let store = store.clone();
    let id = thread.id.clone();
    let harness = thread.harness.clone();
    let worktree = match &thread.workspace {
        ThreadWorkspace::Worktree { path, branch, base } => {
            Some((path.clone(), branch.clone(), base.clone()))
        }
        _ => None,
    };
    let running = matches!(
        thread.status,
        ThreadStatus::Running | ThreadStatus::WaitingApproval
    );
    // A project's thread is resolved, not put away.
    let is_projects = thread.number().is_some();
    let is_coordinator = thread.is_coordinator();
    let delete = deleting::title(thread);
    let thread_copy = side_menus::Copied::of(thread);
    let of_thread = is_projects.then(|| side_menus::OfThread::new(thread));
    move |mut menu, window, cx| {
        if let Some(thread) = &of_thread {
            return thread.menu(menu, &store, rename.clone(), window, cx);
        }
        let (rename, i1) = (rename.clone(), id.clone());
        if !is_coordinator {
            menu = menu.item(
                PopupMenuItem::new("Rename")
                    .icon(IconName::SquarePen)
                    .on_click(move |_, window, cx| {
                        let id = i1.clone();
                        // After the menu closes, so the field keeps focus.
                        let rename = rename.clone();
                        window.defer(cx, move |window, cx| rename(id, window, cx));
                    }),
            );
        }
        // Without `ui.extras` it has what today's menu of a thread has.
        let extras = theme::extras(cx);
        if extras {
            menu = side_menus::pin_pane_and_id(menu, &store, &id, cx);
        } else if is_coordinator {
            let (store, id) = (store.clone(), id.clone());
            let open = PopupMenuItem::new("Open Project").on_click(move |_, _, cx| {
                let id = id.clone();
                store.update(cx, |s, cx| s.select_thread(id, cx))
            });
            menu = menu.item(open);
        }
        // What follows would end it, or make another of it.
        if is_coordinator {
            return menu;
        }
        if extras {
            menu = fork_submenu(menu.separator(), &store, &id, &harness, window, cx);
        } else {
            menu = side_menus::hand_to(menu.separator(), &store, &id, &harness, window, cx);
        }
        if let Some((path, _, base)) = worktree.as_ref().filter(|_| !extras) {
            let path = path.clone();
            menu = menu
                .item(side_menus::merge(&store, &id, base, running))
                .item(
                    PopupMenuItem::new(side_menus::SHOW_FOLDER)
                        .icon(IconName::FolderOpen)
                        .on_click(move |_, _, cx| {
                            cx.reveal_path(std::path::Path::new(&path));
                        }),
                );
        }
        if extras {
            menu = side_menus::of_a_copy(menu, thread_copy.as_ref(), &store, cx);
        }
        let (s, t) = (store.clone(), id.clone());
        let (s2, t2) = (store.clone(), id.clone());
        menu.separator()
            .item(
                PopupMenuItem::new("Close Chat")
                    .icon(IconName::X)
                    .on_click(move |_, _, cx| {
                        let t = t.clone();
                        s.update(cx, |s, cx| s.set_done(t, true, cx));
                    }),
            )
            .item(
                PopupMenuItem::new(delete.clone())
                    .icon(IconName::Trash)
                    .on_click(move |_, _, cx| deleting::delete_threads(&s2, vec![t2.clone()], cx)),
            )
    }
}

/// "Fork ▸" with one entry per agent: the same agent continues the real
/// conversation, another starts from a handoff summary.
fn fork_submenu(
    menu: gpui_kit::component::menu::PopupMenu,
    store: &Entity<AppStore>,
    thread_id: &ThreadId,
    current: &HarnessId,
    window: &mut Window,
    cx: &mut Context<gpui_kit::component::menu::PopupMenu>,
) -> gpui_kit::component::menu::PopupMenu {
    use gpui_kit::component::menu::PopupMenuItem;
    let agents = store.read(cx).available_harnesses();
    let (store, thread_id, current) = (store.clone(), thread_id.clone(), current.clone());
    menu.submenu_with_icon(
        Some(Icon::new(IconName::GitFork)),
        "Fork",
        window,
        cx,
        move |mut sub, _, _| {
            for &(h, name) in &agents {
                let (s, t) = (store.clone(), thread_id.clone());
                let label = if h == current.as_str() {
                    format!("{name} · same conversation")
                } else {
                    format!("{name} · from a summary")
                };
                sub = sub.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                    let t = t.clone();
                    s.update(cx, |s, cx| s.fork_thread(t, HarnessId(h.into()), None, cx));
                }));
            }
            sub
        },
    )
}

/// The menu for several sidebar threads picked together.
fn bulk_menu_items(
    ids: Vec<ThreadId>,
    store: &Entity<AppStore>,
    view: gpui_kit::WeakEntity<WorkspaceView>,
) -> impl Fn(
    gpui_kit::component::menu::PopupMenu,
    &mut Window,
    &mut Context<gpui_kit::component::menu::PopupMenu>,
) -> gpui_kit::component::menu::PopupMenu
+ 'static {
    use gpui_kit::component::menu::PopupMenuItem;
    let store = store.clone();
    move |menu, _, cx| {
        let n = ids.len();
        let clear = {
            let view = view.clone();
            move |cx: &mut gpui_kit::App| {
                let _ = view.update(cx, |v, cx| {
                    v.ends_picking();
                    cx.notify();
                });
            }
        };
        let (s1, i1, c1) = (store.clone(), ids.clone(), clear.clone());
        let (s2, i2, c2) = (store.clone(), ids.clone(), clear.clone());
        let c3 = clear.clone();
        let (s4, i4) = (store.clone(), ids.clone());
        let picked = ids
            .iter()
            .filter_map(|id| store.read(cx).workspace.thread(id));
        let more = if picked.clone().any(asks_before) {
            "…"
        } else {
            ""
        };
        // Pin them all, unless all are pinned already.
        let pin = {
            let pinned = &store.read(cx).pinned_threads;
            !ids.iter().all(|t| pinned.contains(t))
        };
        let (s5, i5, c5) = (store.clone(), ids.clone(), clear.clone());
        menu.item(
            PopupMenuItem::new(if pin {
                format!("Pin ({n})")
            } else {
                format!("Unpin ({n})")
            })
            .icon(if pin { IconName::Pin } else { IconName::PinOff })
            .on_click(move |_, _, cx| {
                s5.update(cx, |s, cx| s.set_threads_pinned(&i5, pin, cx));
                c5(cx);
            }),
        )
        .item(
            PopupMenuItem::new(format!("Open in Panes ({n})"))
                .icon(IconName::Columns2)
                .on_click(move |_, _, cx| {
                    for id in &i1 {
                        let id = id.clone();
                        s1.update(cx, |s, cx| s.open_pane(id, cx));
                    }
                    c1(cx);
                }),
        )
        .item(
            PopupMenuItem::new(format!("Close ({n})"))
                .icon(IconName::X)
                .on_click(move |_, _, cx| {
                    for id in &i2 {
                        let id = id.clone();
                        s2.update(cx, |s, cx| s.set_done(id, true, cx));
                    }
                    c2(cx);
                }),
        )
        .item(
            PopupMenuItem::new("Clear Selection")
                .icon(IconName::X)
                .on_click(move |_, _, cx| c3(cx)),
        )
        .separator()
        .item(
            PopupMenuItem::new(format!("Delete ({n}){more}"))
                .icon(IconName::Trash)
                .on_click(move |_, _, cx| {
                    // (They stay picked until they are gone: the person may say no.)
                    deleting::delete_threads(&s4, i4.clone(), cx);
                }),
        )
    }
}

/// Cards over the message box, half the window at most. It shows when there
/// is more of them.
#[derive(IntoElement)]
struct PinnedCards {
    /// The first card: the next one starts at its top.
    id: SharedString,
    cards: Vec<AnyElement>,
}

impl gpui_kit::RenderOnce for PinnedCards {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let scroll =
            window.use_keyed_state(self.id.clone(), cx, |_, _| gpui_kit::ScrollHandle::new());
        let scroll = scroll.read(cx).clone();
        div()
            .relative()
            .child(
                v_flex()
                    .id(self.id)
                    .max_h(window.viewport_size().height * 0.5)
                    .overflow_y_scroll()
                    .track_scroll(&scroll)
                    .gap_2()
                    .pb_2()
                    .children(self.cards),
            )
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .child(Scrollbar::vertical(&scroll).mode(ScrollbarMode::Always)),
            )
    }
}

/// The agent a first chat is with: the usual one, else one that is there.
/// `None` while it isn't known whether the usual one is.
fn first_agent(
    usual: &HarnessId,
    enabled: &[(String, String)],
    installed: impl Fn(&str) -> Option<bool>,
) -> Option<HarnessId> {
    let is_enabled = enabled.iter().any(|(id, _)| id == usual.as_str());
    if is_enabled && installed(usual.as_str())? {
        return Some(usual.clone());
    }
    (enabled.iter())
        .find(|(id, _)| installed(id) == Some(true))
        .map(|(id, _)| HarnessId(id.clone()))
}

fn confirm_archive(
    thread_id: ThreadId,
    reason: String,
    store: Entity<AppStore>,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) {
    use gpui_kit::component::WindowExt as _;

    use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};
    window.open_dialog(cx, move |dialog, _, _| {
        let dialog = dialog.centered();
        let (store, thread_id) = (store.clone(), thread_id.clone());
        dialog
            .title(crate::reader::title("Close this chat?"))
            .child(crate::reader::text(format!(
                "{reason}. Closing removes the worktree and discards them; the branch is kept."
            )))
            .footer(
                DialogFooter::new()
                    .child(DialogClose::new().child(buttons::soft("cancel").label("Cancel")))
                    .child(DialogAction::new().child(buttons::sure("ok").label("Close anyway"))),
            )
            .on_ok(move |_, _, cx| {
                let t = thread_id.clone();
                store.update(cx, |s, cx| s.close_chat(t, true, cx));
                true
            })
    });
}

/// A quiet choice under the message box of a chat that hasn't begun.
fn place_button(
    id: &'static str,
    icon: IconName,
    label: impl Into<SharedString>,
    p: &Palette,
) -> gpui_kit::component::button::Button {
    let label: SharedString = label.into();
    let button = buttons::bare(id)
        .low()
        .accessibility_label(label.clone())
        .debug_selector(|| format!("place {id}"));
    button.child(
        h_flex()
            .gap(px(7.))
            .items_center()
            .text_sm()
            .text_color(p.muted_foreground)
            .child(Icon::new(icon).small())
            .child(div().max_w(px(220.)).truncate().child(label))
            .child(Icon::new(IconName::ChevronDown).xsmall()),
    )
}

/// In the project's folder itself, or in a new worktree.
fn workspace_picker(
    thread_id: &ThreadId,
    current: &ThreadWorkspace,
    store: &Entity<AppStore>,
    p: &Palette,
) -> AnyElement {
    use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
    let wants = current.is_new_worktree();
    let choices = [
        (false, "Local", IconName::Laptop),
        (true, "New worktree", IconName::GitBranch),
    ];
    let (_, label, icon) = choices[usize::from(wants)];
    let (store, thread_id) = (store.clone(), thread_id.clone());
    place_button("workspace", icon, label, p)
        .dropdown_menu(move |mut menu, _, _| {
            for (worktree, label, icon) in choices {
                let (store, thread_id) = (store.clone(), thread_id.clone());
                menu = menu.item(
                    PopupMenuItem::new(label)
                        .icon(icon)
                        .checked(worktree == wants)
                        .on_click(move |_, _, cx| {
                            let id = thread_id.clone();
                            store
                                .update(cx, |s, cx| s.set_thread_workspace(id, worktree, None, cx));
                        }),
                );
            }
            menu
        })
        .into_any_element()
}

pub(crate) fn pretty_model(id: &str) -> String {
    // Provider-qualified ids (ACP agents): `opencode/iceman-free` → `iceman-free`.
    if let Some((_, name)) = id.rsplit_once('/') {
        return name.to_owned();
    }
    if let Some(rest) = id.strip_prefix("gpt-") {
        // gpt-5.1-codex → GPT-5.1 Codex
        let mut parts = rest.split('-');
        let version = parts.next().unwrap_or_default();
        let tail: Vec<String> = parts
            .map(|w| {
                let mut c = w.chars();
                c.next()
                    .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                    .unwrap_or_default()
            })
            .collect();
        return format!("GPT-{version} {}", tail.join(" "))
            .trim()
            .to_owned();
    }
    let rest = id.strip_prefix("claude-").unwrap_or(id);
    let mut parts = rest.split('-');
    let Some(family) = parts.next() else {
        return id.to_owned();
    };
    let version: Vec<&str> = parts.take_while(|s| s.len() <= 2).collect();
    let mut name = crate::info_cards::capital(family);
    if !version.is_empty() {
        name.push(' ');
        name.push_str(&version.join("."));
    }
    name
}

const SETTINGS_TEMPLATE: &str = r##"# Aere Agents settings — changes apply live.

[ui]
# theme = "system"          # system | light | dark
# accent = "#6e5bff"        # any #rrggbb
# font_family = "Inter"     # default: system UI font
# mono_font_family = "JetBrains Mono"
# font_size = 14
# mono_font_size = 12.5
# density = "comfortable"   # comfortable | compact
# content_width = 780       # conversation column width (px)

[harness.claude]
# path = "auto"
# enabled = true

[threads]
# start_in = "auto"         # what new chats may do at first
"##;

/// What a turn-map tick's card says: the first line of the message at
/// `message`, and the start of its turn's reply as plain text.
/// A tick beside the timeline: a message you sent.
enum TurnMark {
    /// In a turn not loaded yet: its place in the thread's outline.
    Earlier {
        outline: usize,
        id: loft_protocol::ItemId,
    },
    /// Here: its row, and its item.
    Row { row: usize, item: usize },
}

fn turn_peek(items: &[loft_protocol::Item], message: usize) -> (String, String) {
    let item = &items[message];
    let reply = items
        .iter()
        .rev()
        .filter(|it| it.parent_id.is_none() && it.turn_id == item.turn_id)
        .find_map(|it| match &it.body {
            loft_protocol::ItemBody::AssistantMessage { text } => Some(text.as_str()),
            _ => None,
        });
    peek_text(item, reply)
}

/// A turn's card: `message` (the user's) and `reply`, the agent's last.
pub(crate) fn peek_text(item: &loft_protocol::Item, reply: Option<&str>) -> (String, String) {
    let loft_protocol::ItemBody::UserMessage {
        text, attachments, ..
    } = &item.body
    else {
        return Default::default();
    };
    let title = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(|l| l.chars().take(90).collect::<String>())
        .unwrap_or_else(|| match attachments.len() {
            0 => "Message".into(),
            1 => "Image".into(),
            n => format!("{n} images"),
        });
    let reply = reply
        .map(|t| {
            // Plain text: no Markdown emphasis, code ticks or headings.
            // Only as much of the reply as can fill the card is looked at.
            let mut flat = String::new();
            for word in t
                .split_whitespace()
                .map(|w| w.replace(['*', '`', '#'], ""))
                .filter(|w| !w.is_empty())
            {
                if !flat.is_empty() {
                    flat.push(' ');
                }
                flat.push_str(&word);
                if flat.chars().count() >= 220 {
                    break;
                }
            }
            flat.chars().take(220).collect::<String>()
        })
        .unwrap_or_default();
    (title, reply)
}

/// Dev hook: one click at `x,y[,after_ms]` (logical pixels from the
/// window's top left) in whichever window is active by then, through the
/// window's own event handling: opens popovers and menus for a screenshot.
fn dev_click(spec: String, window: &mut Window, cx: &mut Context<WorkspaceView>) {
    let n: Vec<f32> = spec
        .trim_start()
        .trim_start_matches("move")
        .split(',')
        .filter_map(|v| v.trim().parse().ok())
        .collect();
    let at = |i: usize, or: f32| n.get(i).copied().unwrap_or(or);
    // `x,y,after_ms,x2,y2`: a drag, pressed at the first place and let go
    // at the second.
    let released = gpui_kit::point(px(at(3, at(0, 10.))), px(at(4, at(1, 10.))));
    // `move x,y,after_ms`: the pointer only passes over, no button held.
    let only_moves = spec.trim_start().starts_with("move");
    // `scroll x,y,after_ms,dy`: the wheel there (dy pixels; positive goes
    // up the page).
    let scroll = spec.trim_start().starts_with("scroll");
    let n: Vec<f32> = if scroll {
        spec.trim_start()
            .trim_start_matches("scroll")
            .split(',')
            .filter_map(|v| v.trim().parse().ok())
            .collect()
    } else {
        n
    };
    let at = |i: usize, or: f32| n.get(i).copied().unwrap_or(or);
    let position = gpui_kit::point(px(at(0, 10.)), px(at(1, 10.)));
    let after = std::time::Duration::from_millis(at(2, 2500.) as u64);
    let wheel = at(3, -200.);
    cx.spawn_in(window, async move |_, cx| {
        use gpui_kit::{
            Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput,
        };
        cx.background_executor().timer(after).await;
        // The front window (Settings, once it has opened), else this one:
        // an app that isn't in front has no active window.
        let Ok(target) =
            cx.update(|window, cx| cx.active_window().unwrap_or_else(|| window.window_handle()))
        else {
            return;
        };
        let (button, modifiers) = (MouseButton::Left, Modifiers::default());
        if scroll {
            for step in [
                PlatformInput::MouseMove(MouseMoveEvent {
                    position,
                    pressed_button: None,
                    modifiers,
                }),
                PlatformInput::Scroll(gpui_kit::ScrollEvent {
                    position,
                    delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(wheel))),
                    ..Default::default()
                }),
            ] {
                let _ = target.update(cx, |_, window, cx| {
                    window.dispatch_event(step, cx);
                });
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(40))
                    .await;
            }
            return;
        }
        for step in [
            PlatformInput::MouseMove(MouseMoveEvent {
                position,
                pressed_button: None,
                modifiers,
            }),
            PlatformInput::MouseDown(MouseDownEvent {
                button,
                position,
                modifiers,
                click_count: 1,
                first_mouse: false,
            }),
            PlatformInput::MouseMove(MouseMoveEvent {
                position: released,
                pressed_button: Some(button),
                modifiers,
            }),
            PlatformInput::MouseUp(MouseUpEvent {
                button,
                position: released,
                modifiers,
                click_count: 1,
            }),
        ]
        .into_iter()
        .enumerate()
        // (The move with the button down is a drag's only.)
        .filter_map(|(ix, step)| (ix != 2 || released != position).then_some(step))
        .take(if only_moves { 1 } else { 4 })
        {
            let _ = cx.update(|window, cx| {
                // This window is already in hand; another one is asked for.
                if target == window.window_handle() {
                    window.dispatch_event(step, cx);
                } else {
                    let _ = target.update(cx, |_, window, cx| {
                        window.dispatch_event(step, cx);
                    });
                }
            });
            cx.background_executor()
                .timer(std::time::Duration::from_millis(40))
                .await;
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::pretty_model;

    #[test]
    fn the_ticks_drawn_are_those_around_the_lit_one() {
        let shown = [(10, 0), (1000, 0), (1000, 500), (1000, 999), (0, 0)]
            .map(|(count, lit)| super::ticks_shown(count, lit));
        assert_eq!(shown, [0..10, 0..90, 455..545, 910..1000, 0..0]);
    }

    #[test]
    fn a_first_chat_is_with_an_agent_that_is_there() {
        use loft_protocol::HarnessId;
        let all = [HarnessId::CLAUDE, HarnessId::CODEX].map(|id| (id.to_owned(), String::new()));
        let usual = HarnessId::claude();
        let first = |enabled: &[(String, String)], claude, codex| {
            let picked = super::first_agent(&usual, enabled, |id| match id {
                HarnessId::CLAUDE => claude,
                _ => codex,
            });
            picked.map(|id| id.0)
        };
        let (yes, no) = (Some(true), Some(false));
        assert_eq!(first(&all, yes, yes).as_deref(), Some(HarnessId::CLAUDE));
        assert_eq!(first(&all, no, yes).as_deref(), Some(HarnessId::CODEX));
        // The other one answered first: that is no reason to take it.
        assert_eq!(first(&all, None, yes), None);
        assert_eq!(first(&all, no, no), None);
        // Turned off.
        assert_eq!(
            first(&all[1..], yes, yes).as_deref(),
            Some(HarnessId::CODEX)
        );
    }

    #[test]
    fn the_details_card_never_changes_how_many_panes_fit_by_itself() {
        use super::pane_cols;
        // Between 900 and 971 wide, two panes beside the card have less
        // than their least width: still two.
        assert_eq!(pane_cols(968., 292.), 2);
        assert_eq!(pane_cols(968., 0.), 2);
        // More than two only where the card leaves room for them.
        assert_eq!(pane_cols(1100., 292.), 2);
        assert_eq!(pane_cols(1100., 0.), 3);
        assert_eq!(pane_cols(1400., 292.), 3);
        assert_eq!(pane_cols(500., 0.), 1);
        assert_eq!(pane_cols(100., 0.), 1);
        assert_eq!(pane_cols(9000., 292.), 8);
    }

    #[test]
    fn the_details_card_moves_the_conversation_only_when_it_must() {
        use super::details_inset;
        // A wide window: the margin holds the card, nothing moves.
        assert_eq!(details_inset(320., 800., 1600.), 0.);
        // Closed: nothing moves.
        assert_eq!(details_inset(0., 800., 900.), 0.);
        // A little short: just enough to clear it.
        assert_eq!(details_inset(320., 800., 1400.), 64.);
        // Narrow: as far as the card is wide.
        assert_eq!(details_inset(320., 800., 1000.), 320.);
    }

    #[test]
    fn doc_notes_are_written_a_block_per_file() {
        use super::{doc_notes_block, doc_notes_image_prefix};
        use crate::panel::docs::{DocNote, Place};
        let note = |n: u32, place: Place, what: &str, text: &str| DocNote {
            n,
            place,
            chip: String::new(),
            what: what.to_owned(),
            note: text.to_owned(),
        };
        let notes = vec![
            (
                "decks/pitch.pptx".to_owned(),
                note(
                    1,
                    Place::Shape { slide: 2, shape: 4 },
                    "slide 2, the shape “Card” (“Hello”)",
                    "Make it blue",
                ),
            ),
            (
                "report.pdf".to_owned(),
                note(
                    1,
                    Place::Page {
                        page: 2,
                        x: 0.5,
                        y: 0.25,
                    },
                    "page 3, 50% across and 25% down",
                    "Wrong total",
                ),
            ),
            (
                "decks/pitch.pptx".to_owned(),
                note(2, Place::Text, "slide 5", "Drop this slide"),
            ),
        ];
        let prefix = doc_notes_image_prefix("report.pdf");
        assert_eq!(prefix, "notes-report.pdf-page-");
        let picture = format!("{prefix}3.png");
        assert_eq!(
            doc_notes_block(&notes, &["screenshot.png", &picture]),
            "Notes on decks/pitch.pptx:\n\
             1. On slide 2, the shape “Card” (“Hello”): Make it blue\n\
             2. On slide 5: Drop this slide\n\n\
             Notes on report.pdf (the attached picture of the page shows them as numbered pins):\n\
             1. On page 3, 50% across and 25% down: Wrong total"
        );
    }

    #[test]
    fn mini_browser_stays_inside_the_conversation() {
        use super::{PREVIEW_CARD_H, PREVIEW_CARD_W, keep_preview_in, preview_card};
        use gpui_kit::{point, px, size};
        let room = size(px(800.), px(600.));
        // Inside: left alone.
        assert_eq!(
            keep_preview_in(point(px(20.), px(150.)), room, preview_card()),
            point(px(20.), px(150.))
        );
        // Past the right/bottom edges, or past the left/top ones.
        assert_eq!(
            keep_preview_in(point(px(-50.), px(-9.)), room, preview_card()),
            point(px(0.), px(0.))
        );
        assert_eq!(
            keep_preview_in(point(px(5000.), px(5000.)), room, preview_card()),
            point(px(800. - PREVIEW_CARD_W), px(600. - PREVIEW_CARD_H))
        );
        // Not laid out yet: as it was.
        let unknown = size(px(0.), px(0.));
        assert_eq!(
            keep_preview_in(point(px(5000.), px(1.)), unknown, preview_card()),
            point(px(5000.), px(1.))
        );
    }

    #[test]
    fn model_names() {
        assert_eq!(pretty_model("claude-opus-5-5"), "Opus 5.5");
        assert_eq!(pretty_model("claude-sonnet-5-5-20261001"), "Sonnet 5.5");
        assert_eq!(pretty_model("gpt-5"), "GPT-5");
        assert_eq!(pretty_model("gpt-5.1-codex-max"), "GPT-5.1 Codex Max");
    }
}
