// Changed for Aere Agents: new here.
//! A project's settings: everything about it that is set rather than looked at, in five pages, on a card over the window that has the project. A
//! column at the left picks the page; at the right it stands under its title, and scrolls.
//!
//! What was typed and isn't saved never goes unseen: the first time somebody closes the card it only says so.

use crate::ink;
use crate::press::ClaimsPress as _;
use crate::project::given::{GivenView, Part};
use crate::settings::project_memory::MemoryPage;
use crate::store::{AppStore, request_in};
use crate::theme::{Palette, dialog_width};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, App, AppContext as _, Context, Entity, FocusHandle,
    FontWeight, Hsla, InteractiveElement as _, IntoElement, KeyBinding, KeyDownEvent, NoAction,
    ParentElement as _, Pixels, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, div, point,
    prelude::FluentBuilder as _, px, rgb,
};
use loft_protocol::{Project, ProjectDefaults, ProjectId, Request, Response};
use std::time::Duration;
use web_time::Instant;

pub(crate) const WIDTH: f32 = 940.;
const HEIGHT: f32 = 700.;
/// Narrower than this, the column gives the page some of its room.
pub(crate) const ROOMY: f32 = 760.;
/// Narrower than this (a phone), the pages stand over the page.
pub(crate) const SLIM: f32 = 520.;
pub(crate) const SIDE: f32 = 232.;
pub(crate) const SIDE_CLOSE: f32 = 184.;
/// The outline is drawn on the card's edge, over what is under it.
pub(crate) const EDGE: f32 = 1.5;
const COMES_IN: Duration = Duration::from_millis(180);
const NOT_SAVED: &str = "Not saved yet. Once more throws it away.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Page {
    General,
    Memory,
    Tools,
    Folders,
    Allowed,
}

impl Page {
    const ALL: [Self; 5] = [
        Self::General,
        Self::Memory,
        Self::Tools,
        Self::Folders,
        Self::Allowed,
    ];

    fn title(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Memory => "Memory",
            Self::Tools => "Tools and skills",
            Self::Folders => "Folders",
            Self::Allowed => "Allowed",
        }
    }

    fn icon(self) -> IconName {
        match self {
            Self::General => IconName::Settings,
            Self::Memory => IconName::FileText,
            Self::Tools => IconName::Sparkles,
            Self::Folders => IconName::Folder,
            Self::Allowed => IconName::ShieldCheck,
        }
    }

    /// Behind its icon, as in the settings of the app.
    fn tile(self, dark: bool) -> Hsla {
        let (light, night) = match self {
            Self::General | Self::Memory => (0x35332E, 0x57544D),
            Self::Tools | Self::Folders => (0x23439B, 0x36569E),
            Self::Allowed => (0x2C5C3B, 0x3C6A4C),
        };
        rgb(if dark { night } else { light }).into()
    }

    /// A little more room above it.
    fn starts_group(self) -> bool {
        matches!(self, Self::Tools | Self::Allowed)
    }

    /// What of the things the person gives the project is on it.
    fn part(self) -> Option<Part> {
        match self {
            Self::General => Some(Part::Instructions),
            Self::Tools => Some(Part::Skills),
            Self::Folders => Some(Part::Folders),
            Self::Memory | Self::Allowed => None,
        }
    }
}

/// The marketplace's, too, which looks the same.
pub(crate) const KEY_CONTEXT: &str = "ProjectCard";

/// Return presses what has the keys. (A dialog's Return says yes to all of it, and this one has nothing to say yes to.)
pub(crate) fn key_bindings() -> Vec<KeyBinding> {
    vec![KeyBinding::new("enter", NoAction, Some(KEY_CONTEXT))]
}

/// Over the window that is in front, once that one is through with what it does.
pub(crate) fn open(store: Entity<AppStore>, project: ProjectId, page: Page, cx: &mut App) {
    let window = cx.active_window();
    let Some(handle) = window.or_else(|| cx.windows().first().copied()) else {
        return;
    };
    cx.defer(move |cx| {
        _ = handle.update(cx, |_, window, cx| show(store, project, page, window, cx));
    });
}

pub(crate) fn show(
    store: Entity<AppStore>,
    project: ProjectId,
    page: Page,
    window: &mut Window,
    cx: &mut App,
) {
    if known(&store, &project, cx).is_none() {
        return;
    }
    let card = cx.new(|cx| ProjectCard::new(store, project, page, window, cx));
    shows(&card, window, cx);
    let focus = card.read(cx).tab(page).clone();
    focus.focus(window, cx);
}

/// The same, with the keys in the instructions.
pub(crate) fn write_instructions(
    store: Entity<AppStore>,
    project: ProjectId,
    window: &mut Window,
    cx: &mut App,
) {
    if known(&store, &project, cx).is_none() {
        return;
    }
    let card = cx.new(|cx| ProjectCard::new(store, project, Page::General, window, cx));
    shows(&card, window, cx);
    let given = card.read(cx).given.clone();
    given.update(cx, |given, cx| given.write(window, cx));
}

fn shows(card: &Entity<ProjectCard>, window: &mut Window, cx: &mut App) {
    let card = card.clone();
    window.open_dialog(cx, move |dialog, window, _| {
        let asked = card.clone();
        dialog
            .centered()
            .w(dialog_width(window, WIDTH))
            .h(height(window))
            .p_0()
            .border_0()
            .shadow_none()
            .bg(gpui_kit::transparent_black())
            .close_button(false)
            .on_ok(|_, _, _| false)
            .on_cancel(move |_, window, cx| !asked.update(cx, |card, cx| card.stays(window, cx)))
            .child(card.clone())
    });
}

/// "Garden|Memory": for trying it without a hand on the mouse.
pub(crate) fn show_named(store: Entity<AppStore>, words: &str, window: &mut Window, cx: &mut App) {
    let (name, page) = words.split_once('|').unwrap_or((words, ""));
    let mut projects = store.read(cx).workspace.projects.iter();
    let project = projects
        .find(|one| one.name == name)
        .map(|one| one.id.clone());
    let mut pages = Page::ALL.into_iter();
    let page = pages.find(|one| one.title() == page);
    if let Some(project) = project {
        show(store, project, page.unwrap_or(Page::General), window, cx);
    }
}

/// As high as it is meant to be, or as there is room for.
pub(crate) fn height(window: &Window) -> Pixels {
    (window.viewport_size().height - px(32.)).min(px(HEIGHT))
}

fn known(store: &Entity<AppStore>, project: &ProjectId, cx: &App) -> Option<Project> {
    let mut all = store.read(cx).workspace.projects.iter();
    all.find(|one| one.id == *project).cloned()
}

pub(crate) struct ProjectCard {
    pub(super) store: Entity<AppStore>,
    project: ProjectId,
    /// How many its agents had made when the card came.
    artifacts: usize,
    page: Page,
    tabs: [FocusHandle; 5],
    scroll: ScrollHandle,
    name: Entity<InputState>,
    /// What the name's field was filled with last.
    named: String,
    /// The name that the engine was given and has said nothing about yet.
    sent: Option<String>,
    given: Entity<GivenView>,
    memory: Entity<MemoryPage>,
    /// "Delete project" was pressed, and waits for a yes.
    asks_delete: Option<Instant>,
    /// They said yes. Its agents are stopped first.
    is_deleting: bool,
    /// The project went, and the card goes with it.
    is_over: bool,
    /// How often a page was picked: each comes in once.
    turned: usize,
    _subs: Vec<Subscription>,
}

impl ProjectCard {
    fn new(
        store: Entity<AppStore>,
        project: ProjectId,
        page: Page,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let named = known(&store, &project, cx).map(|project| project.name);
        let named = named.unwrap_or_default();
        let name = cx.new(|cx| {
            let mut name = InputState::new(window, cx).placeholder("Name");
            name.set_value(named.clone(), window, cx);
            name
        });
        let given = cx.new(|cx| GivenView::new(store.clone(), project.clone(), window, cx));
        let scroll = ScrollHandle::new();
        let memory =
            cx.new(|cx| MemoryPage::new(store.clone(), project.clone(), scroll.clone(), cx));
        let subs = vec![
            cx.subscribe_in(&name, window, |this, _, event, window, cx| {
                // (Another app came to the front: they are still at it.)
                let is_left = matches!(event, InputEvent::Blur) && window.is_window_active();
                if is_left || matches!(event, InputEvent::PressEnter { .. }) {
                    this.rename(window, cx);
                }
            }),
            // What had the keys isn't there any more (a note that was saved, a button that asked). Else they went to the window behind the card.
            cx.on_focus_lost(window, |this, window, cx| {
                if window.has_active_dialog(cx) && !this.is_over {
                    this.tab(this.page).clone().focus(window, cx);
                    if this.page == Page::Memory {
                        (this.memory).update(cx, |memory, cx| memory.write(window, cx));
                    }
                }
            }),
            cx.observe_in(&store, window, |this, _, window, cx| {
                this.follow(window, cx);
                cx.notify();
            }),
            // (What stands beside the title depends on it.)
            cx.observe(&memory, |_, _, cx| cx.notify()),
        ];
        let project_id = project.clone();
        request_in(
            &store,
            Request::ListArtifacts { project_id },
            cx,
            |this: &mut Self, answer, cx| {
                if let Ok(Response::Artifacts { artifacts }) = answer {
                    this.artifacts = artifacts.len();
                    cx.notify();
                }
            },
        );
        let mut this = Self {
            store,
            project,
            artifacts: 0,
            page,
            tabs: std::array::from_fn(|_| cx.focus_handle().tab_stop(true)),
            scroll,
            name,
            named,
            sent: None,
            given,
            memory,
            asks_delete: None,
            is_deleting: false,
            is_over: false,
            turned: 0,
            _subs: subs,
        };
        this.turn(page, cx);
        this
    }

    fn tab(&self, page: Page) -> &FocusHandle {
        &self.tabs[page as usize]
    }

    fn turn(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = page;
        self.turned += 1;
        self.asks_delete = None;
        self.memory.update(cx, |memory, _| memory.asks_nothing());
        self.scroll.set_offset(point(px(0.), px(0.)));
        if let Some(part) = page.part() {
            self.given.update(cx, |given, cx| given.show(part, cx));
        }
        cx.notify();
    }

    fn pick(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        // (What had the keys goes with its page: the arrows go on from here.)
        self.tab(page).clone().focus(window, cx);
        if page != self.page {
            // (Its field goes with the page.)
            self.rename(window, cx);
            self.turn(page, cx);
        }
    }

    /// The project as it is by now.
    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = known(&self.store, &self.project, cx) else {
            if !std::mem::replace(&mut self.is_over, true) {
                // (Also what stands over it.)
                window.close_all_dialogs(cx);
            }
            return;
        };
        if self.sent.is_none() && project.name != self.named {
            let is_typed = *self.name.read(cx).value() != *self.named;
            self.named = project.name.clone();
            // (What is being typed stays.)
            if !is_typed {
                self.fill_name(window, cx);
            }
        }
    }

    fn fill_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.named.clone();
        (self.name).update(cx, |field, cx| field.set_value(name, window, cx));
    }

    /// Return, or going on to something else. Empty, it keeps the one it has.
    fn rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.name.read(cx).value().trim().to_owned();
        if typed.is_empty() || typed == self.named {
            self.fill_name(window, cx);
            return;
        }
        let had = std::mem::replace(&mut self.named, typed.clone());
        self.sent = Some(typed.clone());
        self.fill_name(window, cx);
        let request = Request::RenameProject {
            project_id: self.project.clone(),
            name: typed.clone(),
        };
        let store = self.store.clone();
        request_in(&store, request, cx, move |this, answer, cx| {
            if this.sent.as_ref() != Some(&typed) {
                return;
            }
            this.sent = None;
            if let Err(err) = answer {
                // It stays in the field, and isn't its name.
                this.named = had;
                this.store
                    .update(cx, |store, cx| store.fail(err.message, cx));
            }
        });
    }

    /// Whether the card stays, though somebody wants to close it: a name that is being typed is put back first, and what isn't saved is told.
    fn stays(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let field = gpui_kit::Focusable::focus_handle(self.name.read(cx), cx);
        if field.contains_focused(window, cx) && *self.name.read(cx).value() != *self.named {
            // (Going with the pointer keeps it, as going to another page does.)
            if window.last_input_was_keyboard() {
                self.fill_name(window, cx);
                return true;
            }
            self.rename(window, cx);
        }
        // Escape goes back to the list first.
        let memory = self.memory.read(cx);
        let is_in_note = self.page == Page::Memory && memory.is_open(cx) && !memory.was_told(cx);
        if is_in_note && window.last_input_was_keyboard() {
            self.memory.update(cx, |memory, cx| memory.leave(cx));
            return true;
        }
        self.holds(cx)
    }

    /// Something isn't saved, and the person wasn't told of just that yet.
    fn holds(&mut self, cx: &mut Context<Self>) -> bool {
        if self
            .given
            .update(cx, |given, cx| given.holds(NOT_SAVED, cx))
        {
            self.turn(Page::General, cx);
            return true;
        }
        if (self.memory).update(cx, |memory, cx| memory.holds(NOT_SAVED, cx)) {
            self.turn(Page::Memory, cx);
            return true;
        }
        self.given.update(cx, |given, _| given.throws_away());
        false
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.stays(window, cx) {
            window.close_dialog(cx);
        }
    }
}

// What it looks like.

/// Rows that belong together, on a sheet of their own.
pub(crate) fn block(title: &'static str, rows: Vec<AnyElement>, p: &Palette) -> AnyElement {
    let rows = rows.into_iter().enumerate().map(|(ix, row)| {
        div()
            .w_full()
            .when(ix > 0, |d| d.border_t_1().border_color(p.border))
            .child(row)
    });
    v_flex()
        .w_full()
        .flex_none()
        .gap(px(6.))
        .when(!title.is_empty(), |d| {
            d.child(
                div()
                    .px(px(3.))
                    .text_size(px(12.5))
                    .font_weight(FontWeight::BOLD)
                    .text_color(p.muted_foreground)
                    .child(title),
            )
        })
        .child(
            v_flex()
                .w_full()
                .rounded(px(12.))
                .border_1()
                .border_color(p.border)
                .bg(p.elevated)
                .overflow_hidden()
                .children(rows),
        )
        .into_any_element()
}

/// What it is, a line about it, and what sets it.
pub(super) fn row(
    label: impl Into<SharedString>,
    note: impl Into<SharedString>,
    control: AnyElement,
    p: &Palette,
) -> AnyElement {
    let note = note.into();
    h_flex()
        .w_full()
        .min_h(px(42.))
        .px(px(13.))
        .py(px(8.))
        .gap(px(14.))
        .items_center()
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(label.into()),
                )
                .when(!note.is_empty(), |d| {
                    let words = div().text_size(px(12.)).text_color(p.muted_foreground);
                    d.child(words.child(note))
                }),
        )
        .child(div().flex_none().child(control))
        .into_any_element()
}

/// "No folders yet."
pub(crate) fn nothing(words: &'static str, p: &Palette) -> AnyElement {
    h_flex()
        .debug_selector(|| words.into())
        .min_h(px(42.))
        .px(px(13.))
        .py(px(8.))
        .items_center()
        .text_size(px(12.))
        .text_color(p.muted_foreground)
        .child(words)
        .into_any_element()
}

/// So long a question takes no yes: it can stand where the button was that brought it.
const NO_YES_YET: Duration = Duration::from_millis(700);

/// A question where its row was since then, with what says yes to it.
pub(super) fn question(
    words: String,
    since: Instant,
    yes: &'static str,
    no: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
    says_yes: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
    p: &Palette,
) -> AnyElement {
    v_flex()
        .w_full()
        .px(px(13.))
        .py(px(10.))
        .gap(px(9.))
        .child(div().text_size(px(13.)).child(words))
        .child(
            h_flex()
                .gap(px(8.))
                .justify_end()
                .child(
                    button("cancel", "Cancel")
                        .debug_selector(|| "say no".into())
                        .on_click(no),
                )
                .child(
                    button("yes", yes)
                        .debug_selector(|| "say yes".into())
                        .text_color(p.danger)
                        .on_click(move |e, window, cx| {
                            let stood = cx.background_executor().now().duration_since(since);
                            if e.click_count() < 2 && stood >= NO_YES_YET {
                                says_yes(e, window, cx);
                            }
                        }),
                ),
        )
        .into_any_element()
}

pub(super) fn button(id: &'static str, label: impl Into<SharedString>) -> Button {
    Button::new(id)
        .debug_selector(move || id.into())
        .cursor_pointer()
        .small()
        .outline()
        .label(label)
}

impl ProjectCard {
    fn side(
        &self,
        project: &Project,
        width: f32,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tabs = Page::ALL.map(|page| self.tab_button(page, p, cx));
        v_flex()
            .w(px(width))
            .h_full()
            .flex_none()
            .px(px(12.))
            .rounded_l(px(aere_ink::Corners::Card.radius() - EDGE))
            .bg(p.sidebar)
            .border_r(px(EDGE))
            .border_color(p.border)
            .child(
                h_flex()
                    .h(px(64.))
                    .flex_none()
                    .pl(px(6.))
                    .gap(px(10.))
                    .items_center()
                    .child(crate::project_icon::badge(project, 28., p))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(14.))
                            .font_weight(FontWeight::BOLD)
                            .child(project.name.clone()),
                    ),
            )
            .children(tabs)
            .into_any_element()
    }

    fn tab_button(&self, page: Page, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let is_on = page == self.page;
        let name = div()
            .relative()
            .text_size(px(13.))
            .font_weight(if is_on {
                FontWeight::BOLD
            } else {
                FontWeight::SEMIBOLD
            })
            .child(page.title())
            .when(is_on, |d| d.child(ink::underline(p)));
        h_flex()
            .id(page.title())
            .debug_selector(move || format!("page {}", page.title()))
            .track_focus(self.tab(page))
            .when(page.starts_group(), |d| d.mt(px(10.)))
            .mb(px(1.))
            .h(px(32.))
            .flex_none()
            .px(px(8.))
            .gap(px(9.))
            .items_center()
            .rounded(px(9.))
            .cursor_pointer()
            .claims_press()
            .when(is_on, |d| d.bg(p.selected))
            .when(!is_on, |d| d.hover(|d| d.bg(p.hover)))
            .focus_visible(|d| d.border_1().border_color(p.foreground))
            .child(
                div()
                    .size(px(22.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .bg(page.tile(p.dark))
                    .text_color(gpui_kit::white())
                    .child(Icon::new(page.icon()).size(px(14.))),
            )
            .child(name)
            .on_click(cx.listener(move |this, _, window, cx| this.pick(page, window, cx)))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                let at = page as usize;
                let to = match event.keystroke.key.as_str() {
                    "up" => at.checked_sub(1),
                    "down" => Some(at + 1),
                    "enter" | "space" => Some(at),
                    _ => return,
                };
                cx.stop_propagation();
                if let Some(page) = to.and_then(|to| Page::ALL.get(to)) {
                    this.pick(*page, window, cx);
                }
            }))
            .into_any_element()
    }

    /// What is done on the page, beside its title.
    fn beside_title(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let add = |id, label, part: Part| {
            button(id, label).on_click(cx.listener(move |this, _, window, cx| {
                this.given
                    .update(cx, |given, cx| given.add(part, window, cx));
            }))
        };
        let button = match self.page {
            Page::Memory if !self.memory.read(cx).is_open(cx) => button("new-note", "New Note")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.memory
                        .update(cx, |memory, cx| memory.open(None, window, cx));
                })),
            Page::Tools => {
                let tool = add("add-tool", "Add Tool…", Part::Tools);
                let skill = add("add-skill", "Add Skill…", Part::Skills);
                return vec![tool.into_any_element(), skill.into_any_element()];
            }
            Page::Folders => add("add-folder", "Add…", Part::Folders),
            _ => return Vec::new(),
        };
        vec![button.into_any_element()]
    }

    fn title(&self, cx: &mut Context<Self>, p: &Palette) -> AnyElement {
        h_flex()
            .h(px(58.))
            .flex_none()
            .pl(px(25.))
            .pr(px(12.))
            .gap(px(10.))
            .items_center()
            .child(
                div().flex_1().min_w_0().child(
                    h_flex().child(
                        ink::title(21.)
                            .relative()
                            .child(self.page.title())
                            .child(ink::underline(p)),
                    ),
                ),
            )
            .children(self.beside_title(cx))
            .child(
                Button::new("close-project-settings")
                    .debug_selector(|| "close project settings".into())
                    .cursor_pointer()
                    .ghost()
                    .small()
                    .icon(IconName::X)
                    .tooltip("Close")
                    .on_click(cx.listener(|this, _, window, cx| this.close(window, cx))),
            )
            .into_any_element()
    }

    fn general(
        &mut self,
        project: &Project,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let id = project.id.clone();
        let muted = id.clone();
        let hears = Switch::new("project-notifications")
            .cursor_pointer()
            .small()
            .checked(!project.is_muted)
            .on_click(cx.listener(move |this, is_on: &bool, _, cx| {
                let (id, is_muted) = (muted.clone(), !is_on);
                this.store
                    .update(cx, |store, cx| store.mute_project(id, is_muted, cx));
            }));
        let hears = div().debug_selector(|| "notifications".into()).child(hears);
        let delete = if let Some(since) = self.asks_delete {
            let threads = self.threads(cx);
            let its = match threads {
                0 => String::new(),
                1 => ", its thread with its worktree and checkpoints".into(),
                n => format!(", its {n} threads with their worktrees and checkpoints"),
            };
            let words = format!(
                "Delete “{}”{its} and what it remembers? The files in its folder stay.",
                project.name
            );
            question(
                words,
                since,
                "Delete",
                cx.listener(|this, _, _, cx| {
                    this.asks_delete = None;
                    cx.notify();
                }),
                cx.listener(move |this, _, _, cx| {
                    (this.asks_delete, this.is_deleting) = (None, true);
                    cx.notify();
                    this.store.update(cx, |store, cx| store.forget_pin(&id, cx));
                    let project_id = id.clone();
                    let request = Request::RemoveProject { project_id };
                    let store = this.store.clone();
                    request_in(&store, request, cx, |this, answer, cx| {
                        if let Err(err) = answer {
                            this.is_deleting = false;
                            cx.notify();
                            this.store
                                .update(cx, |store, cx| store.fail(err.message, cx));
                        }
                    });
                }),
                p,
            )
        } else {
            let label = if self.is_deleting {
                "Deleting…"
            } else {
                "Delete…"
            };
            let delete = button("delete-project", label)
                .text_color(p.danger)
                .disabled(self.is_deleting)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.asks_delete = Some(cx.background_executor().now());
                    // (The question is higher than its row, and the last on the page.)
                    this.scroll.scroll_to_bottom();
                    cx.notify();
                }));
            row("Delete project", "", delete.into_any_element(), p)
        };
        vec![
            block("", vec![self.name_block(project, p, cx)], p),
            self.given.clone().into_any_element(),
            block("Models", self.models(project, p, cx), p),
            block(
                "",
                vec![
                    row("Notifications", "", hears.into_any_element(), p),
                    delete,
                ],
                p,
            ),
        ]
    }

    fn threads(&self, cx: &App) -> usize {
        let threads = self.store.read(cx).workspace.threads.iter();
        let of_it = threads.filter(|t| t.project_id == self.project && !t.is_coordinator());
        of_it.count()
    }

    /// Its icon and name, and when it was made.
    fn name_block(&self, project: &Project, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let threads = self.threads(cx);
        let s = if threads == 1 { "" } else { "s" };
        let artifacts = match self.artifacts {
            0 => String::new(),
            1 => " · 1 artifact".into(),
            n => format!(" · {n} artifacts"),
        };
        let made = chrono::DateTime::from_timestamp_millis(project.created_at_ms);
        let made = made.map(|made| made.with_timezone(&chrono::Local).format("%b %-d"));
        let made = made.map_or(String::new(), |made| format!("Made {made} · "));
        v_flex()
            .px(px(13.))
            .pt(px(13.))
            .pb(px(11.))
            .gap(px(8.))
            .child(
                h_flex()
                    .gap(px(10.))
                    .items_center()
                    .child(self.icon(project, p, cx))
                    .child(
                        div()
                            .debug_selector(|| "project name".into())
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.name)),
                    ),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(p.muted_foreground)
                    .child(format!("{made}{threads} thread{s}{artifacts}")),
            )
            .into_any_element()
    }

    fn icon(&self, project: &Project, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let icon = crate::project_icon::badge(project, 50., p);
        // Its picture is one of the files on this computer.
        if self.store.read(cx).is_elsewhere() {
            return icon;
        }
        let (view, has_own) = (cx.weak_entity(), project.icon.is_some());
        Button::new("project-icon")
            .debug_selector(|| "project icon".into())
            .cursor_pointer()
            .ghost()
            .size(px(50.))
            .p_0()
            .tooltip("Icon")
            .child(icon)
            .dropdown_menu(move |menu, _, _| {
                let (picks, resets) = (view.clone(), view.clone());
                menu.item(
                    PopupMenuItem::new("Choose Picture…").on_click(move |_, _, cx| {
                        _ = picks.update(cx, |this, cx| this.pick_icon(cx));
                    }),
                )
                .item(PopupMenuItem::new("Automatic").checked(!has_own).on_click(
                    move |_, _, cx| {
                        _ = resets.update(cx, |this, cx| this.set_icon(None, cx));
                    },
                ))
            })
            .into_any_element()
    }

    fn pick_icon(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Use as Icon".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picked.await
                && let Some(path) = paths.into_iter().next()
            {
                _ = this.update(cx, |this, cx| this.set_icon(Some(path), cx));
            }
        })
        .detach();
    }

    fn set_icon(&mut self, path: Option<std::path::PathBuf>, cx: &mut Context<Self>) {
        let project = self.project.clone();
        self.store
            .update(cx, |store, cx| store.set_project_icon(project, path, cx));
    }

    fn folders(
        &mut self,
        project: &Project,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let place = self.workplace(project, cx);
        vec![
            self.given.clone().into_any_element(),
            block("New threads", vec![row("Work in", "", place, p)], p),
        ]
    }

    fn workplace(&self, project: &Project, cx: &mut Context<Self>) -> AnyElement {
        const PLACES: [(Option<bool>, &str); 3] = [
            (None, "As in Settings ▸ Worktrees"),
            (Some(false), "The folder itself"),
            (Some(true), "A copy of their own"),
        ];
        let now = project.defaults.worktree;
        let label = PLACES.iter().find(|(place, _)| *place == now);
        let label = label.map_or("", |(_, label)| label);
        let (view, defaults) = (cx.weak_entity(), project.defaults.clone());
        button("threads-work-in", label)
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                for (place, label) in PLACES {
                    let (view, defaults) = (view.clone(), defaults.clone());
                    let item = PopupMenuItem::new(label).checked(place == now);
                    menu = menu.item(item.on_click(move |_, _, cx| {
                        let defaults = ProjectDefaults {
                            worktree: place,
                            ..defaults.clone()
                        };
                        _ = view.update(cx, |this, cx| {
                            let project = this.project.clone();
                            (this.store).update(cx, |store, cx| {
                                store.set_project_defaults(project, defaults, cx)
                            });
                        });
                    }));
                }
                menu
            })
            .into_any_element()
    }
}

impl Render for ProjectCard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let Some(project) = known(&self.store, &self.project, cx) else {
            return div().into_any_element();
        };
        let width = f32::from(dialog_width(window, WIDTH));
        let is_slim = width < SLIM;
        let groups = match self.page {
            Page::General => self.general(&project, &p, cx),
            Page::Memory => vec![self.memory.clone().into_any_element()],
            Page::Tools => vec![self.given.clone().into_any_element()],
            Page::Folders => self.folders(&project, &p, cx),
            Page::Allowed => vec![block(
                "",
                vec![nothing("Threads ask before they act.", &p)],
                &p,
            )],
        };
        // A note that is open scrolls by itself.
        let is_note = self.page == Page::Memory && self.memory.read(cx).is_open(cx);
        let page = v_flex()
            .id("project-card-page")
            .flex_1()
            .min_h_0()
            .w_full()
            .when(!is_note, |d| {
                d.overflow_y_scroll().track_scroll(&self.scroll)
            })
            .child(
                v_flex()
                    .w_full()
                    .when(is_note, |d| d.h_full())
                    .px(px(22.))
                    .pt(px(6.))
                    .pb(px(22.))
                    .gap(px(18.))
                    .children(groups),
            );
        let page = v_flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(self.title(cx, &p))
            .child(page)
            .with_animation(
                ("project-card-page", self.turned),
                Animation::new(COMES_IN),
                |d, along| d.opacity(along),
            );
        let side = match is_slim {
            true => self.pages_on_top(&p, cx),
            false => {
                let width = if width < ROOMY { SIDE_CLOSE } else { SIDE };
                self.side(&project, width, &p, cx)
            }
        };
        div()
            .debug_selector(|| "project settings".into())
            .relative()
            .w_full()
            // (What the dialog puts it into grows with it.)
            .h(height(window))
            .text_color(p.foreground)
            .key_context(KEY_CONTEXT)
            .child(ink::sheet(p.foreground, &p))
            .child(
                div()
                    .relative()
                    .size_full()
                    .p(px(EDGE))
                    .flex()
                    .when(is_slim, |d| d.flex_col())
                    .child(side)
                    .child(page),
            )
            .into_any_element()
    }
}

impl ProjectCard {
    /// On a phone: the pages beside each other, over the one that is shown.
    fn pages_on_top(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let tabs = Page::ALL.map(|page| self.tab_button(page, p, cx));
        h_flex()
            .id("project-card-pages")
            .flex_none()
            .w_full()
            .p(px(8.))
            .gap(px(4.))
            .items_end()
            .overflow_x_scroll()
            .border_b(px(EDGE))
            .border_color(p.border)
            .children(tabs)
            .into_any_element()
    }
}
