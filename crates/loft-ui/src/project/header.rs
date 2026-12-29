// Changed for Aere Agents: new here.
//! What a project's page is headed by: its stamp, its name with the project's menu behind it, and how many threads wait for the person.

use super::naming::{NameField, Named};
use crate::panel::Tab;
use crate::press::ClaimsPress as _;
use crate::theme::Palette;
use crate::workspace::WorkspaceView;
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, DismissEvent, Entity, FocusHandle, Focusable as _,
    FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window, deferred, div,
    prelude::FluentBuilder as _, px,
};
use loft_protocol::{Project, ProjectId, ThreadId};
use std::time::Duration;

/// A name longer than this loses its middle.
const NAME_WIDTH: f32 = 320.;
/// A press on the name may be the first of two: so long the menu waits for the second.
const SECOND_PRESS: Duration = Duration::from_millis(350);

/// What the workspace keeps of it.
#[derive(Default)]
pub(crate) struct Header {
    /// The project whose name is typed over, and that name.
    renaming: Option<(ProjectId, String, Entity<NameField>, Subscription)>,
    menu: Option<Menu>,
    /// The menu comes when no second press does.
    waits: Option<Task<()>>,
}

struct Menu {
    of: ProjectId,
    entries: Entity<PopupMenu>,
    /// What had the keyboard before.
    before: Option<FocusHandle>,
    _watch: Subscription,
}

#[cfg(all(test, feature = "test-support"))]
impl Header {
    pub(crate) fn has_menu(&self) -> bool {
        self.menu.is_some()
    }
}

impl WorkspaceView {
    /// Left in the strip over a project's page.
    pub(crate) fn project_name(
        &mut self,
        project: &Project,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = project.id.clone();
        // Another page, or another name meanwhile: what was typed isn't for it.
        let same = |r: &(ProjectId, String, _, _)| r.0 == id && r.1 == project.name;
        if !self.page.renaming.as_ref().is_none_or(same) {
            self.page.renaming = None;
        }
        if self.page.menu.as_ref().is_some_and(|menu| menu.of != id) {
            self.page.menu = None;
        }
        let name = match &self.page.renaming {
            Some((.., field, _)) => div()
                .w(px(NAME_WIDTH))
                .flex_initial()
                .min_w(px(80.))
                .child(field.clone())
                .into_any_element(),
            None => self.name_button(project, p, cx),
        };
        let menu = self.page.menu.as_ref().map(|menu| {
            let menu = div()
                .absolute()
                .top(px(34.))
                .left(px(34.))
                .occlude()
                .child(menu.entries.clone());
            deferred(menu).with_priority(1)
        });
        div()
            .relative()
            .flex()
            .flex_initial()
            .min_w_0()
            .gap(px(12.))
            .items_center()
            .child(crate::project_icon::badge(project, 26., p))
            .child(name)
            .children(menu)
            .into_any_element()
    }

    fn name_button(&self, project: &Project, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let (id, of) = (project.id.clone(), project.id.clone());
        let words = div().id("project-name-words");
        #[cfg(all(test, feature = "test-support"))]
        let words = words.debug_selector(|| "project name".into());
        let words = words
            .min_w_0()
            .max_w(px(NAME_WIDTH))
            .relative()
            .child(
                div()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis_middle()
                    .child(super::thread_row::one_line(&project.name)),
            )
            .child(crate::ink::underline(p))
            .claims_press()
            .on_click(
                cx.listener(move |this, e: &gpui_kit::ClickEvent, window, cx| {
                    cx.stop_propagation();
                    this.page.waits = None;
                    if e.click_count() >= 2 {
                        this.rename_project_in_place(&id, window, cx);
                        return;
                    }
                    let id = id.clone();
                    this.page.waits = Some(cx.spawn_in(window, async move |this, cx| {
                        cx.background_executor().timer(SECOND_PRESS).await;
                        _ = this.update_in(cx, |this, window, cx| {
                            this.page.waits = None;
                            this.open_project_menu(&id, window, cx);
                        });
                    }));
                }),
            );
        let button = div().id("project-menu");
        #[cfg(all(test, feature = "test-support"))]
        let button = button.debug_selector(|| "project menu".into());
        crate::ink::title(17.)
            .font_weight(FontWeight::SEMIBOLD)
            .flex_initial()
            .min_w_0()
            .child(
                button
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(px(30.))
                    .min_w_0()
                    .px(px(2.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(|d| d.bg(p.hover))
                    .tooltip(super::thread_row::tip(project.name.clone()))
                    .child(words)
                    .child(
                        Icon::new(IconName::ChevronDown)
                            .size(px(12.))
                            .flex_none()
                            .text_color(p.muted_foreground),
                    )
                    .claims_press()
                    // The ▾: nothing to wait for.
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.page.waits = None;
                        this.open_project_menu(&of, window, cx);
                    })),
            )
            .into_any_element()
    }

    /// Esc while the name is typed over: it stays.
    pub(crate) fn stops_renaming_project(&mut self, cx: &mut Context<Self>) -> bool {
        let field = self.page.renaming.as_ref().map(|r| r.2.clone());
        field.is_some_and(|field| {
            field.update(cx, |field, cx| field.end(false, cx));
            true
        })
    }

    fn rename_project_in_place(
        &mut self,
        id: &ProjectId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut projects = self.store.read(cx).workspace.projects.iter();
        let Some(name) = projects.find(|p| p.id == *id).map(|p| p.name.clone()) else {
            return;
        };
        let field = cx.new(|cx| NameField::new(name.clone(), 17., window, cx));
        let watch = cx.subscribe_in(&field, window, |this, _, Named(name), window, cx| {
            let Some((id, _, field, _)) = this.page.renaming.take() else {
                return;
            };
            if let Some(name) = name.clone() {
                this.store
                    .update(cx, |s, cx| s.rename_project(id, name, cx));
            }
            if field.read(cx).has_keys(window, cx) {
                this.focus_chat(window, cx);
            }
            cx.notify();
        });
        self.page.renaming = Some((id.clone(), name, field, watch));
        cx.notify();
    }

    fn open_project_menu(&mut self, id: &ProjectId, window: &mut Window, cx: &mut Context<Self>) {
        // A press on the name while it is open closes it.
        if self.page.menu.take().is_some() {
            return cx.notify();
        }
        let store = self.store.read(cx);
        if store.project_shown() != Some(id) {
            return;
        }
        let is_pinned = store.pinned_projects.contains(id);
        let before = window.focused(cx);
        let view = cx.weak_entity();
        let entries = PopupMenu::build(window, cx, |menu, _, _| {
            let item =
                |words: &str,
                 icon,
                 act: fn(&mut Self, &ProjectId, &mut Window, &mut Context<Self>)| {
                    let (view, id) = (view.clone(), id.clone());
                    PopupMenuItem::new(words.to_owned()).icon(icon).on_click(
                        move |_, window, cx| {
                            let (view, id) = (view.clone(), id.clone());
                            // Once the menu is gone, so that a field keeps the keyboard.
                            window.defer(cx, move |window, cx| {
                                _ = view.update(cx, |view, cx| act(view, &id, window, cx));
                            });
                        },
                    )
                };
            let settings =
                |this: &mut Self, id: &ProjectId, _: &mut Window, cx: &mut Context<Self>| {
                    crate::settings::open_project(this.store.clone(), id.clone(), cx);
                };
            menu.item(item(
                "Open Project",
                IconName::PanelLeft,
                |this, id, _, cx| {
                    let id = id.clone();
                    this.store.update(cx, |s, cx| s.open_project(id, cx));
                },
            ))
            .separator()
            .item(item("Project Settings…", IconName::Settings, settings))
            .item(item("Change Icon…", IconName::Image, settings))
            .item(item(
                "Folders…",
                IconName::Folder,
                |this, _, window, cx| {
                    this.open_tab(Tab::Context, window, cx);
                },
            ))
            .item(item(
                if is_pinned { "Unpin" } else { "Pin" },
                if is_pinned {
                    IconName::PinOff
                } else {
                    IconName::Pin
                },
                |this, id, _, cx| {
                    let id = id.clone();
                    this.store.update(cx, |s, cx| s.toggle_pinned(id, cx));
                },
            ))
            .item(item(
                "Rename…",
                IconName::SquarePen,
                |this, id, window, cx| {
                    this.rename_project_in_place(id, window, cx);
                },
            ))
            .separator()
            .item(item(
                "Remove Project…",
                IconName::Trash,
                |this, id, window, cx| {
                    let mut projects = this.store.read(cx).workspace.projects.iter();
                    if let Some(name) = projects.find(|p| p.id == *id).map(|p| p.name.clone()) {
                        let store = this.store.clone();
                        crate::workspace::confirm_remove_project(
                            store,
                            id.clone(),
                            name,
                            window,
                            cx,
                        );
                    }
                },
            ))
        });
        let watch = cx.subscribe_in(
            &entries,
            window,
            |this, menu, _: &DismissEvent, window, cx| {
                let had_keys = menu.read(cx).focus_handle(cx).contains_focused(window, cx);
                if let Some(menu) = this.page.menu.take()
                    && let Some(before) = menu.before.filter(|_| had_keys)
                {
                    before.focus(window, cx);
                }
                cx.notify();
            },
        );
        entries.read(cx).focus_handle(cx).focus(window, cx);
        self.page.menu = Some(Menu {
            of: id.clone(),
            entries,
            before,
            _watch: watch,
        });
        cx.notify();
    }

    /// The project's threads that wait for the person.
    fn waiting(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<ThreadId> {
        let list = self
            .panel
            .update(cx, |panel, cx| panel.threads_list(window, cx));
        list.map_or(Vec::new(), |list| list.read(cx).waiting().to_vec())
    }

    /// "Needs you · 2". The one that waits opens; of several the list is shown.
    pub(crate) fn needs_you_pill(
        &mut self,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let count = Some(self.waiting(window, cx).len()).filter(|count| *count > 0)?;
        let pill = div().id("project-needs-you");
        #[cfg(all(test, feature = "test-support"))]
        let pill = pill.debug_selector(move || format!("needs you {count}"));
        let tint = super::thread_row::Colors::of(p).tint;
        Some(
            pill.flex_none()
                .flex()
                .items_center()
                .gap(px(6.))
                .h(px(26.))
                .px(px(12.))
                .rounded_full()
                .bg(tint)
                .cursor_pointer()
                .text_size(px(12.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.red)
                .child(crate::ink::needs_you(p))
                .when(!crate::theme::is_narrow(window), |d| d.child("Needs you ·"))
                .child(count.to_string())
                .tooltip(super::thread_row::tip("Threads waiting on you"))
                .claims_press()
                .on_click(cx.listener(|this, _, window, cx| this.show_waiting(window, cx)))
                .into_any_element(),
        )
    }

    fn show_waiting(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let waiting = self.waiting(window, cx);
        if let [one] = waiting.as_slice() {
            let one = one.clone();
            self.store.update(cx, |s, cx| s.open_beside(one, cx));
            return;
        }
        self.leave_beside(window, cx);
        self.open_tab(Tab::Threads, window, cx);
        let list = self
            .panel
            .update(cx, |panel, cx| panel.threads_list(window, cx));
        if let Some(list) = list {
            list.update(cx, |list, cx| {
                list.reveal(super::list::Group::NeedsYou, window, cx)
            });
        }
    }

    /// The keyboard goes to the message box of the chat that shows.
    pub(crate) fn focus_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(thread) = self.store.read(cx).selected_thread() {
            self.store
                .update(cx, |s, cx| s.set_beside_active(false, cx));
            let composer = self.composer_for(&thread, window, cx);
            composer.update(cx, |c, cx| c.focus(window, cx));
        }
    }

    /// Whether the keyboard is in `thread`'s message box.
    pub(crate) fn types_in(&self, thread: &ThreadId, window: &Window, cx: &App) -> bool {
        self.composer_of(thread)
            .is_some_and(|c| c.read(cx).focus_handle(cx).is_focused(window))
    }
}
