// Changed for Aere Agents: new here.
//! A project's settings: everything about it that is set rather than looked at, in five pages, on a card over the window that has the project. A
//! column at the left picks the page; at the right it stands under its title, and scrolls.
//!
//! What was typed and isn't saved never goes unseen: the first time somebody closes the card it only says so.

use crate::buttons::{self, Fits as _, Tip as _};
use crate::ink;
use crate::press::ClaimsPress as _;
use crate::project::allowed::AllowedView;
use crate::project::changes::ChangesView;
use crate::project::given::{GivenView, Part};
use crate::project::market;
use crate::reader::Says as _;
use crate::settings::project_memory::MemoryPage;
use crate::store::{AppStore, request_in};
use crate::theme::{Palette, dialog_width};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Icon, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, AnyWindowHandle, App, AppContext as _, Context,
    Entity, FocusHandle, FontWeight, Global, Hsla, InteractiveElement as _, IntoElement,
    KeyBinding, KeyDownEvent, NoAction, ParentElement as _, Pixels, Render, ScrollHandle,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, WeakEntity, Window,
    div, point, prelude::FluentBuilder as _, px, rgb,
};
use loft_protocol::{Doomed, NewIcon, Project, ProjectId, Request, Response, Stamp};
use std::collections::HashMap;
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

/// The cards that stand over a window, by window.
#[derive(Default)]
struct Cards(HashMap<AnyWindowHandle, WeakEntity<ProjectCard>>);

impl Global for Cards {}

/// Whether `window` may close. Not while what was written on the card over it
/// isn't saved: the card says so, and the next time it may.
pub(crate) fn may_go(window: &mut Window, cx: &mut App) -> bool {
    let cards = cx.default_global::<Cards>();
    let card = cards.0.get(&window.window_handle());
    let Some(card) = card.and_then(WeakEntity::upgrade) else {
        return true;
    };
    !window.has_active_dialog(cx) || !card.update(cx, |card, cx| card.holds(cx))
}

/// The same for all windows. The one that may not comes to the front.
pub(crate) fn may_all_go(cx: &mut App) -> bool {
    let cards = &mut cx.default_global::<Cards>().0;
    cards.retain(|_, card| card.upgrade().is_some());
    let windows: Vec<AnyWindowHandle> = cards.keys().copied().collect();
    windows.into_iter().all(|handle| {
        let may = handle.update(cx, |_, window, cx| {
            let may = may_go(window, cx);
            if !may {
                window.activate_window();
            }
            may
        });
        may.unwrap_or(true)
    })
}

fn shows(card: &Entity<ProjectCard>, window: &mut Window, cx: &mut App) {
    let cards = cx.default_global::<Cards>();
    cards.0.insert(window.window_handle(), card.downgrade());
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
    /// The stamp picked since the icons came: the next pick goes on from there, whatever the engine said by then.
    stamp_picked: Option<Stamp>,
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
    /// The one that it didn't take.
    refused: Option<String>,
    given: Entity<GivenView>,
    /// What its threads may do without asking.
    allowed: Entity<AllowedView>,
    /// What its agents changed about it.
    changes: Entity<ChangesView>,
    memory: Entity<MemoryPage>,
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
        let allowed = cx.new(|cx| AllowedView::new(store.clone(), project.clone(), cx));
        let has = given.read(cx).given().clone();
        let changes = cx.new(|cx| ChangesView::new(store.clone(), project.clone(), has, cx));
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
            // The window goes, and the card with it.
            cx.on_release(|this, cx| this.keeps_name(cx)),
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
            // The person may have put a folder back.
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() && this.page == Page::Folders {
                    this.looks_at_folders(cx);
                }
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
            stamp_picked: None,
            artifacts: 0,
            page,
            tabs: std::array::from_fn(|_| cx.focus_handle().tab_stop(true)),
            scroll,
            name,
            named,
            sent: None,
            refused: None,
            given,
            allowed,
            changes,
            memory,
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
        self.memory.update(cx, |memory, _| memory.asks_nothing());
        self.scroll.set_offset(point(px(0.), px(0.)));
        if let Some(part) = page.part() {
            self.given.update(cx, |given, cx| given.show(part, cx));
        }
        if page == Page::Folders {
            self.looks_at_folders(cx);
        }
        cx.notify();
    }

    /// Whether they are there: what is known may be old.
    fn looks_at_folders(&self, cx: &mut Context<Self>) {
        let project = self.project.clone();
        (self.store).update(cx, |store, cx| store.look_at_folders(&project, cx));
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
                this.refused = Some(typed);
                this.store
                    .update(cx, |store, cx| store.fail(err.message, cx));
            }
        });
    }

    /// The name that is still typed as the card is gone.
    fn keeps_name(&mut self, cx: &mut App) {
        let name = self.name.read(cx).value().trim().to_owned();
        let is_known = name == self.named || self.refused.as_ref() == Some(&name);
        if self.is_over || name.is_empty() || is_known {
            return;
        }
        let project_id = self.project.clone();
        self.store.update(cx, |store, cx| {
            let request = Request::RenameProject { project_id, name };
            store.request_result(request, cx, |store, answer, cx| {
                if let Err(err) = answer {
                    store.fail(err.message, cx);
                }
            });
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
            .id((title, ix))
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
                    .id("block")
                    .heads(title, 2)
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
pub(crate) fn row(
    label: impl Into<SharedString>,
    note: impl Into<SharedString>,
    control: AnyElement,
    p: &Palette,
) -> AnyElement {
    let (label, note) = (label.into(), note.into());
    super::look::called(&label, &note)
        .flex()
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
                        .child(label),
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
pub(crate) fn nothing(words: impl Into<SharedString>, p: &Palette) -> AnyElement {
    let words = words.into();
    let named = words.to_string();
    h_flex()
        .debug_selector(move || named)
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
pub(crate) fn question(
    words: String,
    since: Instant,
    yes: &'static str,
    no: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
    says_yes: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
    _p: &Palette,
) -> AnyElement {
    let words = div().text_size(px(13.)).child(words);
    let yes = buttons::sure("yes").label(yes);
    asks(words.into_any_element(), since, yes, no, says_yes)
}

/// `yes`: the button that says so.
pub(crate) fn asks(
    words: AnyElement,
    since: Instant,
    yes: Button,
    no: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
    says_yes: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    v_flex()
        .w_full()
        .px(px(13.))
        .py(px(10.))
        .gap(px(9.))
        .child(words)
        .child(
            h_flex()
                .gap(px(buttons::GAP))
                .justify_end()
                .child(
                    buttons::soft("cancel")
                        .on_row()
                        .label("Cancel")
                        .debug_selector(|| "say no".into())
                        .on_click(no),
                )
                .child(yes.on_row().debug_selector(|| "say yes".into()).on_click(
                    move |e, window, cx| {
                        let stood = cx.background_executor().now().duration_since(since);
                        if e.click_count() < 2 && stood >= NO_YES_YET {
                            says_yes(e, window, cx);
                        }
                    },
                )),
        )
        .into_any_element()
}

pub(crate) fn button(id: &'static str, label: impl Into<SharedString>, cx: &App) -> Button {
    buttons::flat(id, cx)
        .debug_selector(move || id.into())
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
            // (Its outline is beside it, not around it: it takes no room.)
            .relative()
            .when(is_on, |d| {
                d.child(ink::outline(aere_ink::Corners::Row, p.foreground))
            })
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
            .role(gpui_kit::Role::Tab)
            .aria_label(page.title())
            .aria_selected(is_on)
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
    fn beside_title(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        // One that was put away can be read.
        if known(&self.store, &self.project, cx).is_some_and(|project| project.is_archived) {
            return None;
        }
        let button = match self.page {
            Page::Memory if !self.memory.read(cx).is_open(cx) => button("new-note", "New Note", cx)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.memory
                        .update(cx, |memory, cx| memory.open(None, window, cx));
                })),
            Page::Tools => {
                button("marketplace", "Marketplace", cx).on_click(cx.listener(
                    |this, _, window, cx| {
                        // (In its place, not over it: like every other way out.)
                        if this.stays(window, cx) {
                            return;
                        }
                        window.close_dialog(cx);
                        market::open(&this.store, &this.project, window, cx);
                    },
                ))
            }
            Page::Folders => {
                button("add-folder", "Add…", cx).on_click(cx.listener(|this, _, window, cx| {
                    this.given
                        .update(cx, |given, cx| given.add_folder(window, cx));
                }))
            }
            _ => return None,
        };
        Some(button.into_any_element())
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
                            .child(crate::reader::title(self.page.title()))
                            .child(ink::underline(p)),
                    ),
                ),
            )
            .children(self.beside_title(cx))
            .child(
                buttons::close("close-project-settings")
                    .debug_selector(|| "close project settings".into())
                    .icon(IconName::X)
                    .tip("Close")
                    .on_click(cx.listener(|this, _, window, cx| this.close(window, cx))),
            )
            .into_any_element()
    }

    fn general(
        &mut self,
        project: &Project,
        is_slim: bool,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let id = project.id.clone();
        let muted = id.clone();
        let hears = Switch::new("project-notifications")
            .accessibility_label("Notifications")
            .cursor_pointer()
            .small()
            .checked(!project.is_muted)
            .on_click(cx.listener(move |this, is_on: &bool, _, cx| {
                let (id, is_muted) = (muted.clone(), !is_on);
                this.store
                    .update(cx, |store, cx| store.mute_project(id, is_muted, cx));
            }));
        let hears = div().debug_selector(|| "notifications".into()).child(hears);
        // It asks only where something would be lost, and the line with Undo is in the workspace: this goes first.
        let delete = button("delete-project", "Delete…", cx)
            .text_color(p.danger)
            .on_click(cx.listener(move |this, _, window, cx| {
                if !this.stays(window, cx) {
                    window.close_dialog(cx);
                    let project_id = id.clone();
                    let store = this.store.clone();
                    cx.defer(move |cx| {
                        let what = vec![Doomed::Project { project_id }];
                        crate::windows::delete_in_front(&store, what, cx);
                    });
                }
            }));
        let (archived, is_away) = (project.id.clone(), project.is_archived);
        let archive = button(
            "archive-project",
            if is_away { "Unarchive" } else { "Archive" },
            cx,
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            let id = archived.clone();
            this.store.update(cx, |store, cx| match is_away {
                true => store.bring_back_project(id, false, cx),
                false => store.archive_project(id, cx),
            });
        }));
        let archive = archive.into_any_element();
        let label = if is_away {
            "Archived"
        } else {
            "Archive project"
        };
        let archive = row(label, "", archive, p);
        let delete = row("Delete project", "", delete.into_any_element(), p);
        vec![
            block("", vec![self.name_block(project, p, cx)], p),
            self.given.clone().into_any_element(),
            self.models_block(project, is_slim, p, cx),
            block(
                "",
                vec![
                    row("Notifications", "", hears.into_any_element(), p),
                    archive,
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
                            .child(Input::new(&self.name).disabled(project.is_archived)),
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
        if project.is_archived {
            return crate::project_icon::badge(project, 50., p).into_any_element();
        }
        let (view, id) = (cx.weak_entity(), project.id.clone());
        let pick: crate::project::icon_picker::Pick = std::rc::Rc::new(move |icon, _, cx| {
            let id = id.clone();
            _ = view.update(cx, |this, cx| {
                this.stamp_picked = match &icon {
                    NewIcon::Stamp { stamp } => Some(*stamp),
                    NewIcon::Picture { .. } => None,
                };
                (this.store).update(cx, |store, cx| store.change_project_icon(id, icon, cx));
                cx.notify();
            });
        });
        let stamp = self.stamp_picked.unwrap_or(project.stamp);
        let has_picture = project.icon.is_some() && self.stamp_picked.is_none();
        let icon = buttons::glyph("project-icon")
            .debug_selector(|| "project icon".into())
            .size(px(50.))
            .p_0()
            .tip("Icon")
            .child(crate::project_icon::badge(project, 50., p));
        gpui_kit::component::popover::Popover::new("project-icon-popover")
            .anchor(gpui_kit::Anchor::TopLeft)
            .p_0()
            .trigger(icon)
            .on_open_change(cx.listener(|this, _: &bool, _, _| this.stamp_picked = None))
            .content(move |_, _, cx| {
                let p = Palette::of(cx);
                crate::project::icon_picker::picker(stamp, has_picture, pick.clone(), &p)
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
            Page::General => self.general(&project, is_slim, &p, cx),
            Page::Memory => vec![self.memory.clone().into_any_element()],
            Page::Tools | Page::Folders => vec![self.given.clone().into_any_element()],
            Page::Allowed => vec![
                self.changes.clone().into_any_element(),
                block(
                    "Allowed without asking",
                    vec![self.allowed.clone().into_any_element()],
                    &p,
                ),
            ],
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
