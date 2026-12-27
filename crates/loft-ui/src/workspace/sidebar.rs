// Changed for Aere Agents.
//! The window's left side: what needs you, projects, chats.

use super::*;
use std::collections::HashSet;

/// Every row is as tall as this, and its logo or badge starts this far in.
const ROW_HEIGHT: f32 = 34.;
const ROW_PAD: f32 = 9.;

impl WorkspaceView {
    /// Open the search field and type in it.
    pub(super) fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar_open = true;
        self.search_open = true;
        self.search.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_open = false;
        self.search.update(cx, |s, cx| s.set_value("", window, cx));
        self.query.clear();
        self.search_messages(cx);
        cx.notify();
    }

    /// A run of rows. With `older`, what nobody touched for 12 hours waits
    /// behind a line at its end.
    fn render_rows(
        &mut self,
        rows: Vec<Nested<'_>>,
        older: bool,
        indent: usize,
        drawn: &mut Vec<ThreadId>,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let (recent, old) = if older {
            split_older(rows, &self.store.read(cx).unread, now_ms())
        } else {
            (rows, Vec::new())
        };
        let mut list = v_flex();
        for row in &recent {
            list = list.child(self.sidebar_row(row, indent, drawn, p, cx));
        }
        if old.is_empty() {
            return list;
        }
        let open = self.show_older;
        if open {
            for row in &old {
                list = list.child(self.sidebar_row(row, indent, drawn, p, cx));
            }
        }
        let count = old.iter().filter(|r| r.depth == 0).count();
        list.child(quiet_row(
            "older-chats",
            if open {
                "Fewer".into()
            } else {
                format!("{count} more")
            },
            14. * indent as f32,
            p,
            cx.listener(|this, _, _, cx| {
                this.show_older = !this.show_older;
                cx.notify();
            }),
        ))
    }

    fn sidebar_row(
        &self,
        row: &Nested<'_>,
        indent: usize,
        drawn: &mut Vec<ThreadId>,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let thread = row.thread;
        let id = &thread.id;
        drawn.push(id.clone());
        let (open, unread) = {
            let store = self.store.read(cx);
            (
                store.selected.as_ref() == Some(id),
                store.unread.contains(id),
            )
        };
        let multi = &self.multi;
        let phone = self.sidebar_width != SIDEBAR_WIDTH;
        let renaming = self.renaming.as_ref().is_some_and(|(r, _, _)| r == id);
        let row_view = thread_row(
            &self.store,
            thread,
            row.depth + indent,
            row.under,
            open,
            multi.contains(id),
            unread,
            self.row_menu.as_ref() == Some(id),
            self.renaming
                .as_ref()
                .filter(|(r, _, _)| r == id)
                .map(|(_, input, _)| input.clone()),
            // A message matched (not just the title): show where.
            self.search_hits
                .get(id)
                .filter(|_| !thread.title.to_lowercase().contains(&self.query)),
            (multi.len() > 1 && multi.contains(id)).then(|| multi.clone()),
            p,
            cx,
        );
        if !phone || renaming {
            return row_view;
        }
        // On a phone the sidebar covers the conversation: a tap on a row
        // (the thread shown already, too) goes to it. Its buttons stop
        // the click before it gets here.
        div()
            .id(SharedString::from(format!("phone-row-{}", id.as_str())))
            .child(row_view)
            .on_click(cx.listener(|this, _, _, cx| {
                this.sidebar_open = false;
                cx.notify();
            }))
            .into_any_element()
    }

    pub(super) fn render_sidebar(
        &mut self,
        phone: bool,
        p: &Palette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (mut projects, mut threads, unread, selected) = {
            let store = self.store.read(cx);
            (
                store.workspace.projects.clone(),
                // Without each agent's commands: nothing here reads them,
                // and with them this copy, made for every frame, was half
                // a megabyte for a couple of dozen threads.
                store
                    .workspace
                    .threads
                    .iter()
                    .map(|thread| loft_protocol::Thread {
                        title: store.title_of(thread),
                        ..thread.without_commands()
                    })
                    .collect::<Vec<_>>(),
                store.unread.clone(),
                store.selected.clone(),
            )
        };
        // Rows picked together (gone threads drop out).
        self.multi.retain(|id| threads.iter().any(|t| &t.id == id));
        // Drafts (new threads not sent yet) go first; everything else stays
        // most recent first. A draft keeps its creation time so typing
        // doesn't re-sort, which would otherwise sink it under any thread
        // that did something since.
        threads.sort_by_key(|t| t.is_started() || t.parent.is_some());
        let searching = !self.query.is_empty();
        projects.retain(|p| !self.store.read(cx).is_chats(p));
        // Pinned projects first, in pin order; then the rest as they were.
        let pins = self.store.read(cx).pinned_projects.clone();
        projects.sort_by_key(|p| pins.iter().position(|x| *x == p.id).unwrap_or(usize::MAX));
        let folded_threads = if searching {
            Default::default()
        } else {
            self.store.read(cx).folded_threads.clone()
        };
        let (archived, live): (Vec<_>, Vec<_>) = threads
            .iter()
            .filter(|t| {
                let name = projects
                    .iter()
                    .find(|p| p.id == t.project_id)
                    .map_or("", |p| p.name.as_str());
                self.search_matches(t, name)
            })
            .partition(|t| t.status == ThreadStatus::Archived);
        let mut live = live;
        live.retain(|t| self.lists_thread(t));

        let mut drawn: Vec<ThreadId> = Vec::new();
        let mut list = v_flex().px(px(11.)).pb_4().gap(px(17.));
        let section = |heading: gpui_kit::Div, rows: gpui_kit::Div| {
            v_flex()
                .gap(px(4.))
                .child(heading.h(px(26.)).pl(px(ROW_PAD)).items_center())
                .child(rows)
        };
        let heading = |text: &'static str| h_flex().child(ink::title(17.).child(text));

        // Whoever waits for an answer comes first, and stands nowhere else.
        let (waiting, rest): (Vec<_>, Vec<_>) = live
            .into_iter()
            .partition(|t| t.status == ThreadStatus::WaitingApproval);
        if !waiting.is_empty() {
            let rows = nest_forks(waiting, &Default::default());
            let rows = rows
                .into_iter()
                .map(|r| Nested {
                    depth: 0,
                    under: None,
                    ..r
                })
                .collect();
            let rows = self.render_rows(rows, false, 0, &mut drawn, p, cx);
            list = list.child(section(heading("Needs you").text_color(p.red), rows));
        }

        let (pinned, rest) = self.split_pinned(rest, cx);
        if !pinned.is_empty() {
            let rows = nest_forks(pinned, &folded_threads);
            let rows = self.render_rows(rows, false, 0, &mut drawn, p, cx);
            list = list.child(section(heading("Pinned"), rows));
        }

        // The project of the open chat, unless that stands further up already.
        let selected = selected.filter(|id| !drawn.contains(id));
        let selected =
            selected.and_then(|id| Some(&threads.iter().find(|t| t.id == id)?.project_id));
        let (mut rows, mut projects_shown) = (v_flex(), false);
        let ids: HashSet<&ProjectId> = projects.iter().map(|p| &p.id).collect();
        for project in &projects {
            let of_it = |t: &&loft_protocol::Thread| t.project_id == project.id;
            // Its threads stand on its page, and here only for a search.
            // Its own chat is the row itself, unless a message in there matched.
            let has_hit = |t: &loft_protocol::Thread| {
                !t.is_coordinator() || self.search_hits.contains_key(&t.id)
            };
            let found: Vec<_> = (rest.iter().chain(&archived).copied())
                .filter(|t| searching && of_it(t) && has_hit(t))
                .collect();
            let is_found = project.name.to_lowercase().contains(&self.query);
            if searching && found.is_empty() && !is_found {
                continue;
            }
            projects_shown = true;
            let threads: Vec<_> = threads.iter().filter(of_it).collect();
            rows = rows.child(project_row(
                &self.store,
                project,
                &threads,
                selected == Some(&project.id),
                &unread,
                window.last_input_was_touch(),
                p,
                cx,
            ));
            let found = nest_forks(found, &folded_threads);
            rows = rows.child(self.render_rows(found, false, 1, &mut drawn, p, cx));
        }
        if !searching || projects_shown {
            let add = icon_button(
                "add-project",
                IconName::Plus,
                p,
                // New, local folder, git URL or GitHub.
                cx.listener(|this, _, window, cx| {
                    crate::new_in::open_sources(cx.entity(), &this.store, window, cx)
                }),
            );
            let heading = heading("Projects").justify_between().pr(px(3.)).child(add);
            list = list.child(section(heading, rows));
        }

        let own: Vec<_> = rest
            .iter()
            .copied()
            .filter(|t| !ids.contains(&t.project_id))
            .collect();
        let archived: Vec<_> = (archived.into_iter())
            .filter(|t| !ids.contains(&t.project_id))
            .collect();
        if !own.is_empty() || !archived.is_empty() {
            let any_old = !searching && {
                let rows = nest_forks(own.clone(), &folded_threads);
                !split_older(rows, &unread, now_ms()).1.is_empty()
            };
            let rows = nest_forks(own, &folded_threads);
            let mut rows = self.render_rows(rows, !searching, 0, &mut drawn, p, cx);
            // Past the oldest: what was put away.
            if !archived.is_empty() && (!any_old || self.show_older) {
                rows = rows.children(self.archived_rows(&archived, p, cx));
            }
            list = list.child(section(heading("Chats"), rows));
        }
        self.visible_rows = drawn;

        v_flex()
            .w(px(self.sidebar_width))
            .h_full()
            .flex_shrink_0()
            .bg(p.sidebar)
            .child(self.sidebar_top(phone, p, window, cx))
            .children((self.search_open || searching).then(|| self.search_field(p, cx)))
            .child(
                v_flex()
                    .id("sidebar-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(list.flex_shrink_0()),
            )
            .child(self.sidebar_foot(p, cx))
            .into_any_element()
    }

    /// Pinned threads in pin order, each with what is under it, and the rest.
    fn split_pinned<'a>(
        &self,
        threads: Vec<&'a loft_protocol::Thread>,
        cx: &gpui_kit::App,
    ) -> (
        Vec<&'a loft_protocol::Thread>,
        Vec<&'a loft_protocol::Thread>,
    ) {
        let mut pinned: Vec<&loft_protocol::Thread> = (self.store.read(cx).pinned_threads.iter())
            .filter_map(|id| threads.iter().copied().find(|t| &t.id == id))
            .collect();
        let mut at = 0;
        while at < pinned.len() {
            let parent = &pinned[at].id;
            let children: Vec<_> = threads
                .iter()
                .copied()
                .filter(|t| {
                    (t.parent.as_ref()).is_some_and(|p| !p.detached && &p.thread_id == parent)
                        && !pinned.iter().any(|x| x.id == t.id)
                })
                .collect();
            pinned.extend(children);
            at += 1;
        }
        let ids: HashSet<&ThreadId> = pinned.iter().map(|t| &t.id).collect();
        let rest = threads
            .into_iter()
            .filter(|t| !ids.contains(&t.id))
            .collect();
        (pinned, rest)
    }

    /// Archived threads: hidden unless asked for; each can be restored.
    fn archived_rows(
        &self,
        archived: &[&loft_protocol::Thread],
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut rows = vec![quiet_row(
            "archived-toggle",
            format!("Archived ({})", archived.len()),
            0.,
            p,
            cx.listener(|this, _, _, cx| {
                this.show_archived = !this.show_archived;
                cx.notify();
            }),
        )];
        if !self.show_archived {
            return rows;
        }
        rows.extend(archived.iter().map(|t| {
            let id = t.id.clone();
            h_flex()
                .gap_2()
                .items_center()
                .h(px(ROW_HEIGHT))
                .px(px(ROW_PAD))
                .text_color(p.muted_foreground)
                .child(div().flex_1().min_w_0().truncate().child(t.title.clone()))
                .child(
                    div()
                        .id(SharedString::from(format!("unarchive-{}", t.id)))
                        .px_1p5()
                        .rounded(px(5.))
                        .text_sm()
                        .cursor_pointer()
                        .hover(|d| d.bg(p.hover).text_color(p.foreground))
                        .child("Restore")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let id = id.clone();
                            this.store.update(cx, |s, cx| s.unarchive_thread(id, cx));
                        })),
                )
                .into_any_element()
        }));
        rows
    }

    /// The top strip: traffic lights or the app's name, and two buttons.
    fn sidebar_top(
        &self,
        phone: bool,
        p: &Palette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        h_flex()
            .id("sidebar-titlebar")
            .group("sidebar-top")
            .on_click(titlebar_double_click)
            .moves_window()
            .flex_none()
            .h(px(HEADER_HEIGHT))
            .pl(px(16.))
            .pr(px(10.))
            .gap(px(4.))
            .items_center()
            .when(!cfg!(target_os = "macos"), |d| {
                d.child(ink::title(20.).child("Aere"))
            })
            .child(div().flex_1())
            .child(
                div()
                    .when(!phone && !window.last_input_was_touch(), |d| {
                        d.invisible().group_hover("sidebar-top", |d| d.visible())
                    })
                    .child(icon_button(
                        "toggle-sidebar",
                        IconName::PanelLeft,
                        p,
                        cx.listener(|this, _, _, cx| {
                            this.sidebar_open = false;
                            cx.notify();
                        }),
                    )),
            )
            .child(icon_button(
                "sidebar-search",
                IconName::Search,
                p,
                cx.listener(|this, _, window, cx| {
                    if this.search_open {
                        this.close_search(window, cx);
                    } else {
                        this.open_search(window, cx);
                    }
                }),
            ))
            .child(icon_button(
                "new-thread",
                IconName::SquarePen,
                p,
                // Where it goes: a project, or none.
                cx.listener(|this, _, window, cx| {
                    crate::new_in::open(cx.entity(), &this.store, window, cx)
                }),
            ))
            .into_any_element()
    }

    fn search_field(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("sidebar-search-field")
            .flex_none()
            .px(px(11.))
            .pb_2()
            .capture_key_down(cx.listener(|this, e: &gpui_kit::KeyDownEvent, window, cx| {
                if e.keystroke.key == "escape" {
                    cx.stop_propagation();
                    this.close_search(window, cx);
                }
            }))
            .child(
                Input::new(&self.search)
                    .prefix(
                        Icon::new(IconName::Search)
                            .small()
                            .text_color(p.muted_foreground),
                    )
                    .cleanable(true),
            )
            .into_any_element()
    }

    /// Settings and scheduled work, and where this window is connected to
    /// when that isn't simply here.
    fn sidebar_foot(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let store = self.store.read(cx);
        let host = store.remote();
        let (color, status) = match (&store.conn, host) {
            (ConnState::Connected, None) => (p.muted_foreground, None),
            (ConnState::Connected, Some(host)) => (p.muted_foreground, Some(format!("On {host}"))),
            (ConnState::Connecting, None) => (p.muted_foreground, Some("Connecting…".into())),
            (ConnState::Connecting, Some(host)) => {
                (p.muted_foreground, Some(format!("Connecting to {host}…")))
            }
            (ConnState::Disconnected(_), None) => (p.danger, Some("Reconnecting…".into())),
            (ConnState::Disconnected(_), Some(host)) => {
                (p.danger, Some(format!("Can't reach {host}")))
            }
        };
        let update = store.any_agent_update();
        h_flex()
            .flex_none()
            .h(px(44.))
            .px(px(12.))
            .gap(px(4.))
            .items_center()
            .child(
                div()
                    .relative()
                    .child(icon_button(
                        "settings",
                        IconName::Settings,
                        p,
                        cx.listener(|this, _, _, cx| this.open_settings(cx)),
                    ))
                    // An agent has a newer release (Settings ▸ Agents).
                    .when(update, |d| {
                        d.child(
                            div()
                                .absolute()
                                .top(px(3.))
                                .right(px(3.))
                                .size(px(7.))
                                .rounded_full()
                                .bg(p.info),
                        )
                    }),
            )
            .child(icon_button(
                "sidebar-automations",
                IconName::Clock,
                p,
                cx.listener(|this, _, _, cx| {
                    this.store.update(cx, |s, cx| {
                        s.automations_open = !s.automations_open;
                        if s.automations_open {
                            s.inbox_open = false;
                            s.board_open = false;
                        }
                        cx.notify();
                    });
                }),
            ))
            .children(status.map(|status| {
                div()
                    .flex_1()
                    .min_w_0()
                    .pl_1()
                    .truncate()
                    .text_sm()
                    .text_color(color)
                    .child(status)
            }))
            .into_any_element()
    }
}

/// A project's row: click it for its page. It says how its threads stand; those that need the person are in the list above.
#[allow(clippy::too_many_arguments)]
fn project_row(
    store: &Entity<AppStore>,
    project: &loft_protocol::Project,
    threads: &[&loft_protocol::Thread],
    open: bool,
    unread: &HashSet<ThreadId>,
    touch: bool,
    p: &Palette,
    cx: &mut Context<WorkspaceView>,
) -> AnyElement {
    let id = project.id.clone();
    let group = SharedString::from(format!("project-{}", project.id));
    let any = |is: fn(&loft_protocol::Thread) -> bool| threads.iter().any(|t| is(t));
    let mark = if any(at_work) {
        Some(working(p))
    } else if any(|t| t.status == ThreadStatus::Error && !t.is_resolved()) {
        Some(failed(p))
    } else {
        // (What is done tells nobody anything any more.)
        let is_over =
            |t: &loft_protocol::Thread| t.is_resolved() || t.status == ThreadStatus::Archived;
        let mut open = threads.iter().filter(|t| !is_over(t));
        open.any(|t| unread.contains(&t.id)).then(|| fresh(p))
    };
    let show = {
        let id = id.clone();
        cx.listener(move |this, e: &gpui_kit::ClickEvent, _, cx| {
            let id = id.clone();
            let beside = e.modifiers().secondary(cx);
            this.multi.clear();
            this.store.update(cx, |s, cx| {
                if beside {
                    s.expect_new_pane();
                }
                s.open_project(id, cx);
            });
            // On a phone the sidebar covers what was picked.
            if this.sidebar_width != SIDEBAR_WIDTH {
                this.sidebar_open = false;
            }
            cx.notify();
        })
    };
    let menu = {
        let store = store.clone();
        let (this_id, this_name) = (id.clone(), project.name.clone());
        move |menu: gpui_kit::component::menu::PopupMenu,
              _: &mut Window,
              cx: &mut Context<gpui_kit::component::menu::PopupMenu>| {
            use gpui_kit::component::menu::PopupMenuItem;
            let pinned = store.read(cx).pinned_projects.contains(&this_id);
            let (s3, i3) = (store.clone(), this_id.clone());
            let (s4, i4) = (store.clone(), this_id.clone());
            let (s5, i5, n5) = (store.clone(), this_id.clone(), this_name.clone());
            menu.item(
                PopupMenuItem::new(if pinned { "Unpin" } else { "Pin" })
                    .icon(if pinned {
                        IconName::PinOff
                    } else {
                        IconName::Pin
                    })
                    .on_click(move |_, _, cx| {
                        let id = i3.clone();
                        s3.update(cx, |s, cx| s.toggle_pinned(id, cx));
                    }),
            )
            .item(
                PopupMenuItem::new("Project Settings…")
                    .icon(IconName::Settings)
                    .on_click(move |_, _, cx| {
                        crate::settings::open_project(s4.clone(), i4.clone(), cx)
                    }),
            )
            .item(
                PopupMenuItem::new("Remove Project…")
                    .icon(IconName::Trash)
                    .on_click(move |_, window, cx| {
                        confirm_remove_project(s5.clone(), i5.clone(), n5.clone(), window, cx)
                    }),
            )
        }
    };
    let row = h_flex().id(SharedString::from(format!("project-head-{}", project.id)));
    #[cfg(all(test, feature = "test-support"))]
    let row = {
        let name = project.name.clone();
        row.debug_selector(move || format!("project {name}"))
    };
    row.group(group.clone())
        .gap(px(10.))
        .items_center()
        .pl(px(ROW_PAD))
        .pr_1p5()
        .h(px(ROW_HEIGHT))
        .rounded(px(aere_ink::Corners::Row.radius()))
        .cursor_pointer()
        .text_base()
        .when(open, |d| {
            d.font_weight(FontWeight::SEMIBOLD)
                .child(ink::outline(aere_ink::Corners::Row, p.foreground))
        })
        .when(!open, |d| d.hover(|d| d.bg(p.hover)))
        .child(crate::project_icon::badge(project, 21., p))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(project.name.clone()),
        )
        .children(mark.map(|mark| {
            div()
                .flex_none()
                .group_hover(group.clone(), |d| d.invisible())
                .child(mark)
        }))
        .child(
            div()
                .id(SharedString::from(format!("new-wrap-{}", project.id)))
                .absolute()
                .right_1p5()
                .when(!touch, |d| {
                    d.invisible().group_hover(group, |d| d.visible())
                })
                .claims_press()
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(icon_button(
                    format!("new-{}", project.id),
                    IconName::Plus,
                    p,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.new_thread(Some(id.clone()), None, cx)
                    }),
                )),
        )
        .relative()
        .on_click(show)
        .context_menu(menu)
        .into_any_element()
}

/// An agent is busy with it: its turn runs, or work it left running does.
fn at_work(thread: &loft_protocol::Thread) -> bool {
    thread.status == ThreadStatus::Running || thread.is_waiting()
}

/// Still, unlike the one in the open chat: a list full of busy threads
/// costs no more to show than any other.
pub(crate) fn working(p: &Palette) -> AnyElement {
    ink::mark(&aere_ink::WORKING, p.muted_foreground)
}

pub(crate) fn failed(p: &Palette) -> AnyElement {
    Icon::new(IconName::CircleAlert)
        .small()
        .text_color(p.danger)
        .into_any_element()
}

/// Something in it you haven't seen.
pub(crate) fn fresh(p: &Palette) -> AnyElement {
    div()
        .flex_none()
        .size(px(8.))
        .rounded_full()
        .bg(p.info)
        .into_any_element()
}

/// A quiet line that shows or hides rows.
fn quiet_row(
    id: impl Into<SharedString>,
    text: String,
    indent: f32,
    p: &Palette,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut gpui_kit::App) + 'static,
) -> AnyElement {
    h_flex()
        .id(ElementId::Name(id.into()))
        .h(px(ROW_HEIGHT))
        .pl(px(ROW_PAD + indent))
        .items_center()
        .rounded(px(aere_ink::Corners::Row.radius()))
        .cursor_pointer()
        .text_sm()
        .text_color(p.muted_foreground)
        .hover(|d| d.bg(p.hover).text_color(p.foreground))
        .child(text)
        .on_click(on_click)
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn thread_row(
    store: &Entity<AppStore>,
    thread: &loft_protocol::Thread,
    depth: usize,
    under: Option<Under>,
    open: bool,
    picked: bool,
    unread: bool,
    menu_open: bool,
    renaming: Option<Entity<InputState>>,
    hit: Option<&loft_protocol::SearchHit>,
    bulk: Option<Vec<ThreadId>>,
    p: &Palette,
    cx: &mut Context<WorkspaceView>,
) -> AnyElement {
    let id = thread.id.clone();
    let editing = renaming.is_some();
    let view = cx.weak_entity();
    let rename = move |id, window: &mut Window, cx: &mut App| {
        _ = view.update(cx, |view, cx| view.start_rename(id, window, cx));
    };
    let trailing = match thread.status {
        ThreadStatus::WaitingApproval => Some(ink::needs_you(p)),
        ThreadStatus::Error => Some(failed(p)),
        _ if at_work(thread) => Some(working(p)),
        // Finished while you were elsewhere.
        _ if unread => Some(fresh(p)),
        _ if !thread.is_started() && thread.parent.is_none() => Some(
            div()
                .text_sm()
                .text_color(p.faint_foreground)
                .child("Draft")
                .into_any_element(),
        ),
        _ => None,
    };
    let trailing = trailing.or_else(|| {
        // A run of an automation: nobody typed it.
        thread.automation_id.is_some().then(|| {
            Icon::new(IconName::Clock)
                .small()
                .text_color(p.faint_foreground)
                .into_any_element()
        })
    });
    // An unsent draft names a new thread until it has a real title.
    let title = match thread.draft_text() {
        Some(draft) if !thread.is_started() && thread.title == "New thread" => {
            draft.lines().next().unwrap_or(draft).trim().to_owned()
        }
        _ => thread.title.clone(),
    };
    let indent = ROW_PAD + 14. * depth.min(4) as f32;
    // Threads under this one fold with a chevron in the margin (on hover,
    // or always while folded).
    let fold = under.map(|u| {
        let (store, id) = (store.clone(), thread.id.clone());
        div()
            .id(SharedString::from(format!("fold-{}", thread.id)))
            .absolute()
            .left(px(indent - 12.))
            .top_0()
            .bottom_0()
            .w(px(12.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.))
            .cursor_pointer()
            .text_color(p.faint_foreground)
            .hover(|d| d.text_color(p.foreground))
            .when(!u.folded, |d| {
                d.invisible().group_hover("thread-row", |d| d.visible())
            })
            .child(
                Icon::new(if u.folded {
                    IconName::ChevronRight
                } else {
                    IconName::ChevronDown
                })
                .xsmall(),
            )
            .claims_press()
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                let id = id.clone();
                store.update(cx, |s, cx| s.set_thread_folded(id, !u.folded, cx));
            })
    });
    // Folded: how many are tucked away, and whether any is at work.
    let tucked = under.filter(|u| u.folded).map(|u| {
        h_flex()
            .flex_none()
            .gap_1()
            .items_center()
            .px_1p5()
            .rounded(px(5.))
            .bg(p.muted)
            .text_xs()
            .text_color(p.muted_foreground)
            .when(u.busy, |d| d.child(working(p)))
            .child(format!("+{}", u.count))
    });
    let row = h_flex().id(SharedString::from(format!("thread-{}", thread.id)));
    #[cfg(all(test, feature = "test-support"))]
    let row = {
        let title = thread.title.clone();
        row.debug_selector(move || format!("chat {title}"))
    };
    row.relative()
        .gap(px(10.))
        .items_center()
        .group("thread-row")
        .children(fold)
        .pl(px(indent))
        .pr_1p5()
        .min_h(px(ROW_HEIGHT))
        .when(hit.is_some(), |d| d.py(px(6.)))
        .rounded(px(aere_ink::Corners::Row.radius()))
        .cursor_pointer()
        .text_base()
        .when(open || unread, |d| d.font_weight(FontWeight::SEMIBOLD))
        .when(open, |d| {
            d.child(ink::outline(aere_ink::Corners::Row, p.foreground))
        })
        .when(picked, |d| d.bg(p.selected))
        .when(!open && !picked, |d| d.hover(|d| d.bg(p.hover)))
        .child(
            div()
                .flex_none()
                .child(mark_of(thread, store.read(cx), 17., p)),
        )
        .child(match (renaming, hit) {
            // Renaming: the title is a field; Esc puts it back.
            (Some(input), _) => div()
                .id("rename-field")
                .flex_1()
                .min_w_0()
                .capture_key_down(cx.listener(|this, e: &gpui_kit::KeyDownEvent, _, cx| {
                    if e.keystroke.key == "escape" {
                        cx.stop_propagation();
                        this.finish_rename(false, cx);
                    }
                }))
                // Clicks in the field stay in the field; a click anywhere
                // else saves.
                .claims_press()
                .on_click(|_, _, cx| cx.stop_propagation())
                .on_mouse_down_out(cx.listener(|this, _, _, cx| this.finish_rename(true, cx)))
                .h(px(22.))
                .flex()
                .items_center()
                .px(px(1.))
                .ml(px(-6.))
                .rounded(px(5.))
                .border_1()
                .border_color(p.accent.opacity(0.8))
                .bg(p.background)
                .child(Input::new(&input).appearance(false).small().text_sm())
                .into_any_element(),
            (None, None) => div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(title)
                .into_any_element(),
            // With the message that matched a search.
            (None, Some(hit)) => v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(div().truncate().child(title))
                .child(search_snippet(hit, p))
                .into_any_element(),
        })
        .children(tucked)
        // Under the pointer, the mark makes way for Archive and
        // a ··· menu (the title gives up room for both).
        .child(
            div()
                .relative()
                .flex_none()
                .when(menu_open, |d| d.min_w(px(46.)))
                .group_hover("thread-row", |d| d.min_w(px(46.)))
                .h(px(20.))
                .flex()
                .items_center()
                .justify_end()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .when(menu_open, |d| d.invisible())
                        .when(!menu_open, |d| {
                            d.group_hover("thread-row", |d| d.invisible())
                        })
                        .children(trailing),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("row-menu-wrap-{}", thread.id)))
                        .absolute()
                        .right_0()
                        .h_full()
                        .pl(px(6.))
                        // Over the end of a long title.
                        .bg(p.sidebar)
                        .when(!menu_open, |d| {
                            d.invisible().group_hover("thread-row", |d| d.visible())
                        })
                        .flex()
                        .items_center()
                        .gap(px(2.))
                        .claims_press()
                        .on_click(|_, _, cx| cx.stop_propagation())
                        // (A project keeps its own chat.)
                        .when(!thread.is_coordinator(), |d| {
                            use gpui_kit::component::button::{Button, ButtonVariants as _};
                            let (store, id) = (store.clone(), thread.id.clone());
                            let (icon, words) = match thread.number() {
                                Some(_) => (IconName::Check, "Resolve"),
                                None => (IconName::Archive, "Archive"),
                            };
                            d.child(
                                Button::new(SharedString::from(format!(
                                    "row-archive-{}",
                                    thread.id
                                )))
                                .cursor_pointer()
                                .icon(icon)
                                .ghost()
                                .xsmall()
                                .tooltip(words)
                                .claims_press()
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    let id = id.clone();
                                    store.update(cx, |s, cx| s.set_done(id, true, cx));
                                }),
                            )
                        })
                        .child({
                            use gpui_kit::component::button::{Button, ButtonVariants as _};
                            use gpui_kit::component::menu::DropdownMenu as _;
                            let row = thread.id.clone();
                            let view = cx.entity().downgrade();
                            Button::new(SharedString::from(format!("row-menu-{}", thread.id)))
                                .cursor_pointer()
                                .icon(IconName::Ellipsis)
                                .ghost()
                                .xsmall()
                                .dropdown_menu_with_anchor(
                                    gpui_kit::Anchor::TopRight,
                                    thread_menu_items(thread, store, rename.clone()),
                                )
                                .on_open_change(move |open, _, cx| {
                                    let row = row.clone();
                                    let open = *open;
                                    _ = view.update(cx, |this, cx| {
                                        if open {
                                            this.row_menu = Some(row);
                                        } else if this.row_menu.as_ref() == Some(&row) {
                                            this.row_menu = None;
                                        }
                                        cx.notify();
                                    });
                                })
                        }),
                ),
        )
        .on_click({
            let reveal = hit.map(|h| h.item_id.clone());
            cx.listener(move |this, event: &gpui_kit::ClickEvent, window, cx| {
                let id = id.clone();
                // Shift-click: every thread from the last one clicked to here.
                if event.modifiers().shift {
                    this.select_range(id, cx);
                    return;
                }
                this.multi.clear();
                this.anchor = Some(id.clone());
                // Double-click: rename in place.
                if event.click_count() == 2 {
                    this.start_rename(id, window, cx);
                    return;
                }
                // ⌘-click (Ctrl elsewhere): beside the current one, in a
                // pane of its own.
                if event.modifiers().secondary(cx) {
                    this.store.update(cx, |s, cx| s.open_pane(id.clone(), cx));
                } else {
                    this.store
                        .update(cx, |s, cx| s.select_thread(id.clone(), cx));
                }
                // From a search: show the message that matched.
                if let Some(item) = reveal.clone() {
                    let thread = this.store.update(cx, |s, cx| s.ensure_thread(&id, cx));
                    thread.update(cx, |t, cx| t.reveal(item, cx));
                }
            })
        })
        .when(!editing, |d| {
            d.on_drag(
                DraggedThread {
                    id: thread.id.clone(),
                    title: thread.title.clone(),
                },
                |d, _, _, cx| cx.new(|_| d.clone()),
            )
        })
        .map(|d| match bulk {
            // Part of a multi-selection: one menu for all of them.
            Some(ids) => d
                .context_menu(bulk_menu_items(ids, store, cx.entity().downgrade()))
                .into_any_element(),
            None => d
                .context_menu(thread_menu_items(thread, store, rename.clone()))
                .into_any_element(),
        })
        .into_any_element()
}

/// A line of a message that matched the sidebar search, the match marked.
fn search_snippet(hit: &loft_protocol::SearchHit, p: &Palette) -> AnyElement {
    let (mut text, mut start, mut end) = (hit.snippet.clone(), hit.start, hit.end);
    let ok = start <= end
        && end <= text.len()
        && text.is_char_boundary(start)
        && text.is_char_boundary(end);
    // The sidebar is narrow: keep only a few words before the match.
    const BEFORE: usize = 14;
    if ok && let Some((cut, _)) = text[..start].char_indices().rev().nth(BEFORE) {
        let kept = text[cut..].trim_start().to_owned();
        let shift = text.len() - kept.len();
        text = format!("…{kept}");
        let ellipsis = '…'.len_utf8();
        start = start - shift + ellipsis;
        end = end - shift + ellipsis;
    }
    let range = ok.then_some(start..end);
    let styled = gpui_kit::StyledText::new(text).with_highlights(range.map(|r| {
        (
            r,
            gpui_kit::HighlightStyle {
                color: Some(p.foreground),
                font_weight: Some(FontWeight::SEMIBOLD),
                background_color: Some(p.accent.opacity(0.22)),
                ..Default::default()
            },
        )
    }));
    h_flex()
        .gap_1()
        .items_center()
        .text_xs()
        .text_color(p.muted_foreground)
        .child(
            Icon::new(if hit.from_user {
                IconName::User
            } else {
                IconName::MessageSquare
            })
            .xsmall()
            .text_color(p.faint_foreground),
        )
        .child(div().flex_1().min_w_0().truncate().child(styled))
        .when(hit.count > 1, |d| {
            d.child(
                div()
                    .flex_none()
                    .text_color(p.faint_foreground)
                    .child(format!("+{}", hit.count - 1)),
            )
        })
        .into_any_element()
}
