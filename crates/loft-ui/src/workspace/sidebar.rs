// Changed for Aere Agents.
//! The window's left side: a new chat, projects, every chat outside them. What stands where is worked out in `side_lists.rs`, the rows are
//! drawn in `side_rows.rs`, their menus are in `side_menus.rs`.

use super::side_lists::{Finds, Lists, Look, OfProject, Row, in_sight, needs_the_person};
use super::side_rows::{self, SideRow, side_row, words};
use super::sidebar_keys::Stop;
use super::*;
use crate::buttons::{self, Tip as _};

/// Left and right of the rows.
pub(super) const MARGIN: f32 = 12.;
/// How high its top is. (With the window's buttons in it as high as today's.)
pub(super) const TOP: f32 = if window_buttons::DRAWN {
    42.
} else {
    HEADER_HEIGHT
};
/// How far a row is moved in under another.
const STEP: f32 = 14.;
/// So much above and below what is in sight is built too.
const SPARE: f32 = 500.;
/// Under the open project.
const BREATH: f32 = 4.;
/// The threads a search shows under their project. The others are on its page.
pub(super) const FOUND: usize = 30;

/// What every row is drawn with.
struct With<'a> {
    store: &'a AppStore,
    /// What the chats outside projects are filed under.
    plain: Vec<ProjectId>,
    p: &'a Palette,
    window: &'a Window,
}

impl WorkspaceView {
    /// Lazily allocate the sidebar search input only when the user opens search.
    fn ensure_search(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        if let Some((search, _)) = &self.search {
            return search.clone();
        }
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search threads"));
        let sub = cx.subscribe_in(&search, window, |this, state, event, _, cx| {
            if matches!(event, InputEvent::Change) {
                this.query = state.read(cx).value().trim().to_lowercase();
                this.search_messages(cx);
                cx.notify();
            }
        });
        self.search = Some((search.clone(), sub));
        search
    }

    /// Open the search field and type in it.
    pub(super) fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar_open = true;
        self.search_open = true;
        self.side_keys.keep_it_open();
        let search = self.ensure_search(window, cx);
        search.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    fn close_search(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.search_open = false;
        self.search = None;
        self.query.clear();
        self.search_messages(cx);
        cx.notify();
    }

    /// Whoever waits for you, else a new chat.
    pub(super) fn ask_agent(&mut self, cx: &mut Context<Self>) {
        self.store.update(cx, |s, cx| {
            let plain = s.chats_projects();
            let threads = s.workspace.threads.iter();
            let needs =
                |t: &&loft_protocol::Thread| needs_the_person(t, plain.contains(&t.project_id));
            let waiting = threads.filter(needs);
            // The one that waits longest.
            let first = waiting
                .min_by_key(|t| t.updated_at_ms)
                .map(|t| t.id.clone());
            match first {
                Some(id) => s.select_thread(id, cx),
                None => s.new_chat(None, cx),
            }
        });
        self.uncover(cx);
    }

    pub(super) fn lists<'a>(&self, store: &'a AppStore, plain: &[ProjectId]) -> Lists<'a> {
        let searching = !self.query.is_empty();
        let finds_name = |name: &str| name.to_lowercase().contains(&self.query);
        // A project's own chat is its row, unless a message in there matched.
        let finds_thread = |t: &loft_protocol::Thread, project: &str| {
            let is_row = t.is_coordinator() && !self.search_hits.contains_key(&t.id);
            !is_row && self.search_matches(t, project)
        };
        let unfolded = Default::default();
        Look {
            projects: &store.workspace.projects,
            threads: &store.workspace.threads,
            plain,
            pinned_projects: &store.pinned_projects,
            pinned_threads: &store.pinned_threads,
            folded: match searching {
                true => &unfolded,
                false => &store.folded_threads,
            },
            // (Its page has the window, no chat.)
            selected: store.selected.as_ref().filter(|_| !store.artifacts_open),
            is_listed: &|t| self.lists_thread(t),
            finds: searching.then_some(Finds {
                name: &finds_name,
                thread: &finds_thread,
            }),
        }
        .lists()
    }

    /// The chats' rows from top to bottom.
    pub(super) fn side_order(&self, cx: &App) -> Vec<ThreadId> {
        let store = self.store.read(cx);
        let plain = store.chats_projects();
        self.lists(store, &plain).order().cloned().collect()
    }

    /// The message a search found in it, when its name says nothing of that.
    fn hit(&self, thread: &loft_protocol::Thread) -> Option<&loft_protocol::SearchHit> {
        let hit = self.search_hits.get(&thread.id)?;
        (!thread.title.to_lowercase().contains(&self.query)).then_some(hit)
    }

    /// How high a chat's row is, with what is left under it.
    fn chat_height(&self, thread: &loft_protocol::Thread, window: &Window) -> f32 {
        let lines = match self.hit(thread) {
            Some(_) => 2. * 1.4 * f32::from(window.rem_size()) + 10.,
            None => side_rows::ROW,
        };
        lines.max(side_rows::ROW).ceil() + side_rows::GAP
    }

    pub(super) fn render_sidebar(
        &mut self,
        phone: bool,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let entity = self.store.clone();
        // Rows picked together (gone threads drop out).
        self.multi
            .retain(|id| entity.read(cx).workspace.thread(id).is_some());
        let window: &Window = window;
        let store = entity.read(cx);
        let with = With {
            store,
            plain: store.chats_projects(),
            p,
            window,
        };
        let lists = self.lists(store, &with.plain);
        if let Some(id) = self.reveals.take() {
            self.reveal(&id, &lists, window);
        }
        let searching = !self.query.is_empty();

        let mut list = v_flex().px(px(MARGIN)).pt(px(2.)).pb_4();
        if !searching {
            let plus = ink::mark(&aere_ink::PLUS, p.foreground);
            let new = side_row(
                SideRow {
                    hint: Some("A new chat outside projects".into()),
                    ..SideRow::new("new-chat", plus, "New chat")
                },
                p,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.store.update(cx, |s, cx| s.new_chat(None, cx));
                this.uncover(cx);
            }));
            #[cfg(all(test, feature = "test-support"))]
            let new = new.debug_selector(|| "new chat".into());
            let sheets = ink::mark(&aere_ink::SHEETS, p.foreground);
            let made = SideRow {
                is_open: store.artifacts_open,
                ..SideRow::new("artifacts", sheets, "Artifacts")
            };
            let made =
                side_row(made, p).on_click(cx.listener(|this, _, _, cx| this.open_artifacts(cx)));
            #[cfg(all(test, feature = "test-support"))]
            let made = made.debug_selector(|| "all artifacts".into());
            list = list.child(new).child(made).child(space(12.));
        }

        if !lists.pinned.is_empty() {
            let rows = side_rows::rows();
            let rows =
                rows.children((lists.pinned.iter()).map(|row| self.chat_row(row, 0., &with, cx)));
            list = list
                .child(side_rows::heading("Pinned", p))
                .child(rows)
                .child(space(12.));
        }

        // With other machines this one has a heading too, in the place of these two.
        let by_machine = self.has_machines(cx);
        if by_machine {
            let mut rows = side_rows::rows().pb(px(side_rows::GAP));
            let mut height = 0.;
            for of in lists.projects.iter().filter(|_| !self.is_shut()) {
                rows = rows.children(self.project_rows(of, &with, cx));
                height += self.projects_height(of, window);
            }
            let away = (!searching).then(|| self.archived_row(p, cx)).flatten();
            if let Some(away) = away.filter(|_| !self.is_shut()) {
                rows = rows.child(away);
                height += side_rows::ROW + side_rows::GAP;
            }
            let heights = |few: usize| {
                let few = lists.chats.iter().take(few);
                few.map(|row| self.chat_height(row.thread, window)).sum()
            };
            let chats = |few: usize| self.chats(&lists.chats[..few], &with, cx);
            let projects = (rows, height);
            if !searching || !lists.projects.is_empty() || !lists.chats.is_empty() {
                let has_away = !searching && !store.archived_projects().is_empty();
                let here = self.this_machine(&lists, projects, has_away, heights, chats, p, cx);
                list = list.child(here);
            }
        }

        if !by_machine && (!searching || !lists.projects.is_empty()) {
            let add = div()
                .id("add-project")
                .flex_none()
                .size(px(26.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(7.))
                .cursor_pointer()
                .hover(|d| d.bg(p.hover))
                .child(ink::mark(&aere_ink::PLUS, p.foreground))
                .tooltip(|window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new("New project").build(window, cx)
                })
                .claims_press()
                .says("New project")
                .on_click(
                    cx.listener(|this, _, window, cx| this.new_project(vec![], None, window, cx)),
                );
            #[cfg(all(test, feature = "test-support"))]
            let add = add.debug_selector(|| "new project".into());
            let heading = side_rows::heading("Projects", p)
                .justify_between()
                .child(add);
            let mut rows = side_rows::rows();
            if lists.projects.is_empty() && self.store.read(cx).archived_projects().is_empty() {
                rows = rows.child(side_rows::nothing("No projects yet.", p));
            }
            for of in &lists.projects {
                rows = rows.children(self.project_rows(of, &with, cx));
            }
            let away = (!searching).then(|| self.archived_row(p, cx)).flatten();
            list = list
                .child(heading)
                .child(rows.children(away))
                .child(space(12.));
        }

        let is_here = !lists.projects.is_empty() || !lists.pinned.is_empty();
        if by_machine {
            let there = self.other_machines(p, window, cx);
            if searching && there.is_empty() && lists.chats.is_empty() && !is_here {
                list = list.child(side_rows::nothing("Nothing found.", p));
            }
            list = list.children(there);
        } else if !searching || !lists.chats.is_empty() {
            list = list.child(side_rows::heading("Chats", p));
            list = match lists.chats.is_empty() {
                true => list.child(side_rows::nothing(
                    "Chats outside projects show up here.",
                    p,
                )),
                false => list.child(self.chats(&lists.chats, &with, cx)),
            };
        } else if !is_here {
            list = list.child(side_rows::nothing("Nothing found.", p));
        }

        v_flex()
            .relative()
            .group("sidebar")
            .w(px(self.sidebar_width))
            .h_full()
            .flex_shrink_0()
            // (Elsewhere the window's frame paints its paper.)
            .when(phone, |d| d.bg(p.page))
            .on_drop(
                cx.listener(|this, paths: &gpui_kit::ExternalPaths, window, cx| {
                    this.drop_folders(paths, window, cx)
                }),
            )
            .child(self.sidebar_top(phone, p, window, cx))
            .children(
                (self.search_open || searching)
                    .then(|| self.search_field(p, cx))
                    .flatten(),
            )
            .child(
                v_flex()
                    .id("sidebar-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.side_scroll)
                    .child(list.flex_shrink_0()),
            )
            .child(self.sidebar_foot(p, cx))
            .on_drag_move(cx.listener(Self::drags_over))
            .children(self.drop_hint(p, cx))
            .into_any_element()
    }

    /// A project, and what a search found in it.
    fn project_rows(&self, of: &OfProject, with: &With, cx: &Context<Self>) -> Vec<AnyElement> {
        let p = with.p;
        let mut rows = vec![self.project_row(of, with, cx)];
        let found = of.found.iter().take(FOUND);
        rows.extend(found.map(|row| self.chat_row(row, STEP, with, cx)));
        if let Some(more) = of.found.len().checked_sub(FOUND).filter(|n| *n > 0) {
            let id = of.project.id.clone();
            let open = cx.listener(move |this: &mut Self, _: &gpui_kit::ClickEvent, _, cx| {
                this.store
                    .update(cx, |s, cx| s.open_project(id.clone(), cx));
                this.uncover(cx);
            });
            let title = format!("{more} more on its page");
            let id = format!("more-of-{}", of.project.id);
            let row = side_rows::more_row(id, title, false, 0, STEP, p).on_click(open);
            rows.push(row.into_any_element());
        }
        // (A breath under the open one.)
        if of.is_open && self.query.is_empty() {
            rows.push(space(BREATH - side_rows::GAP).into_any_element());
        }
        rows
    }

    /// How high [`Self::project_rows`] is, with what is left under it.
    fn projects_height(&self, of: &OfProject, window: &Window) -> f32 {
        let found = of.found.iter().take(FOUND);
        let found: f32 = found.map(|row| self.chat_height(row.thread, window)).sum();
        let more = if of.found.len() > FOUND { 1. } else { 0. };
        let breath = if of.is_open && self.query.is_empty() {
            BREATH
        } else {
            0.
        };
        (1. + more) * (side_rows::ROW + side_rows::GAP) + found + breath
    }

    /// The chats' rows: however many there are, only those in sight are built.
    fn chats(&self, rows: &[Row], with: &With, cx: &Context<Self>) -> gpui_kit::Div {
        let window = with.window;
        let sight = self.sight(window);
        let from = sight.start - self.chats_at.get().unwrap_or_default();
        let sizes = rows.iter().map(|row| self.chat_height(row.thread, window));
        let (built, before, after) = in_sight(sizes, from..from + sight.end - sight.start, SPARE);
        #[cfg(all(test, feature = "test-support"))]
        built
            .clone()
            .for_each(|_| crate::items::built::one(&ThreadId::from("sidebar".to_owned()), "row"));
        let (scroll, at) = (self.side_scroll.clone(), self.chats_at.clone());
        let view = cx.entity().downgrade();
        let place = gpui_kit::canvas(
            move |bounds, _, cx| {
                let top = f32::from(bounds.top() - scroll.bounds().top() - scroll.offset().y);
                // Moved further than the spare rows reach: others are in sight now.
                if at
                    .replace(Some(top))
                    .is_none_or(|was| (was - top).abs() > SPARE / 2.)
                {
                    cx.defer(move |cx| _ = view.update(cx, |_, cx| cx.notify()));
                }
            },
            |_, _, _, _| {},
        );
        let rows = &rows[built];
        v_flex()
            .relative()
            .child(place.absolute().top_0().left_0().size_0())
            .child(space(before))
            .children(rows.iter().map(|row| {
                div()
                    .flex_none()
                    .h(px(self.chat_height(row.thread, window)))
                    .child(self.chat_row(row, 0., with, cx))
            }))
            .child(space(after))
    }

    /// What part of the list is in sight.
    fn sight(&self, window: &Window) -> std::ops::Range<f32> {
        let mut height = f32::from(self.side_scroll.bounds().size.height);
        if height <= 0. {
            height = f32::from(window.viewport_size().height);
        }
        let top = -f32::from(self.side_scroll.offset().y);
        top..top + height
    }

    /// Scrolls to a chat's row, unless it is in sight.
    fn reveal(&self, id: &ThreadId, lists: &Lists, window: &Window) {
        let (Some(at), Some(top)) = (
            lists.chats.iter().position(|row| &row.thread.id == id),
            self.chats_at.get(),
        ) else {
            return;
        };
        let above = lists.chats[..at].iter();
        let above: f32 = above.map(|row| self.chat_height(row.thread, window)).sum();
        let (top, sight) = (top + above, self.sight(window));
        if top < sight.start || top + side_rows::ROW > sight.end {
            let middle = (sight.end - sight.start) / 2.;
            let to = gpui_kit::point(px(0.), px(-(top - middle).max(0.)));
            self.side_scroll.set_offset(to);
        }
    }

    /// On a phone the sidebar covers what was picked in it.
    pub(super) fn uncover(&mut self, cx: &mut Context<Self>) {
        if self.sidebar_width != SIDEBAR_WIDTH {
            self.sidebar_open = false;
            cx.notify();
        }
    }

    /// The field its name is changed in, while it is.
    fn rename_field(&self, named: Named, p: &Palette, cx: &Context<Self>) -> Option<AnyElement> {
        let (_, input, _) = self.renaming.as_ref().filter(|(it, _, _)| *it == named)?;
        let field = div()
            .id("rename-field")
            .w_full()
            .capture_key_down(cx.listener(|this, e: &gpui_kit::KeyDownEvent, window, cx| {
                if e.keystroke.key == "escape" {
                    cx.stop_propagation();
                    this.ends_side_rename(false, window, cx);
                }
            }))
            // Clicks in the field stay in the field; a click anywhere else
            // saves.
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
            .child(Input::new(input).appearance(false).small().text_sm());
        #[cfg(all(test, feature = "test-support"))]
        let field = field.debug_selector(|| "rename".into());
        Some(field.into_any_element())
    }

    /// A project: a click opens its page, a second one renames it.
    fn project_row(&self, of: &OfProject, with: &With, cx: &Context<Self>) -> AnyElement {
        let p = with.p;
        let project = of.project;
        let menu = || {
            let view = cx.entity().downgrade();
            let rename = WorkspaceView::start_project_rename;
            side_menus::project_menu(project, of.is_open, &self.store, view, rename)
        };
        let options = of.is_open.then(|| {
            options_button(
                "project",
                project.id.as_str(),
                &project.name,
                "Rename, folders, coordinator, archive",
                menu(),
                p,
            )
        });
        let row = side_row(
            SideRow {
                needs: of.needs,
                is_open: of.is_open,
                button: options,
                instead: self.rename_field(Named::Project(project.id.clone()), p, cx),
                ..SideRow::new(
                    format!("project-head-{}", project.id),
                    crate::project_icon::badge(project, 22., p),
                    project.name.clone(),
                )
            },
            p,
        );
        #[cfg(all(test, feature = "test-support"))]
        let row = {
            let (name, needs) = (project.name.clone(), of.needs);
            let badge = (needs > 0).then(|| {
                div()
                    .absolute()
                    .size_0()
                    .debug_selector(move || format!("{needs} in {name}"))
            });
            let name = project.name.clone();
            row.children(badge)
                .debug_selector(move || format!("project {name}"))
        };
        let id = project.id.clone();
        let stop = Stop::Project(id.clone());
        let row = self.with_keys(row, stop, &project.name, p, with.window, cx);
        row.on_click(
            cx.listener(move |this, e: &gpui_kit::ClickEvent, window, cx| {
                this.ends_picking();
                if e.click_count() == 2 {
                    this.start_project_rename(id.clone(), window, cx);
                    return;
                }
                // ⌘-click (Ctrl elsewhere): beside the current one.
                let beside = e.modifiers().secondary(cx);
                this.store.update(cx, |s, cx| {
                    if beside {
                        s.expect_new_pane();
                    }
                    s.open_project(id.clone(), cx);
                });
                this.uncover(cx);
            }),
        )
        .context_menu(menu())
        .into_any_element()
    }

    fn chat_row(&self, row: &Row, inset: f32, with: &With, cx: &Context<Self>) -> AnyElement {
        let With {
            store, p, window, ..
        } = *with;
        let thread = row.thread;
        let id = &thread.id;
        let is_closed = thread.status == ThreadStatus::Archived;
        let is_draft = !thread.is_started() && thread.parent.is_none();
        let title = chat_title(thread, store);
        let is_open = !store.artifacts_open && store.selected.as_ref() == Some(id);
        let hit = self.hit(thread);
        let editing = self.rename_field(Named::Chat(id.clone()), p, cx);
        let is_editing = editing.is_some();
        let found = hit.map(|hit| {
            v_flex()
                .gap(px(2.))
                .child(div().truncate().child(title.clone()))
                .child(search_snippet(hit, p))
                .into_any_element()
        });
        let view = cx.entity().downgrade();
        let is_plain = with.plain.contains(&thread.project_id);
        let needs = needs_the_person(thread, is_plain);
        // A right-click's menu; without one (on a phone) the open row has a button for it.
        let button = (is_open && window.last_input_was_touch() && is_plain).then(|| {
            options_button(
                "chat",
                id.as_str(),
                &thread.title,
                "Rename, close, delete",
                side_menus::chat_menu(thread, &self.store, view.clone()),
                p,
            )
        });
        let side = side_row(
            SideRow {
                instead: editing.or(found),
                detail: Some(match is_draft {
                    true => "Draft".into(),
                    false => side_rows::ago(thread.last_used_ms(), now_ms()).into(),
                }),
                needs: usize::from(needs),
                button,
                is_open,
                is_faded: is_closed,
                inset: inset + STEP * row.depth.min(4) as f32,
                ..SideRow::new(
                    format!("thread-{id}"),
                    mark_of(thread, store, 16., p),
                    title,
                )
            },
            p,
        );
        #[cfg(all(test, feature = "test-support"))]
        let side = {
            let title = thread.title.clone();
            let badge = needs.then(|| title.clone());
            let badge = badge.map(|title| {
                div()
                    .absolute()
                    .size_0()
                    .debug_selector(move || format!("{title} waits"))
            });
            side.children(badge)
                .debug_selector(move || format!("chat {title}"))
        };
        let stop = Stop::Chat(id.clone());
        let side = self.with_keys(side, stop, &thread.title, p, window, cx);
        let bulk = (self.multi.len() > 1 || self.is_picking) && self.multi.contains(id);
        let side = side
            .when(self.multi.contains(id), |d| d.bg(p.selected))
            .children(row.under.map(|under| self.fold(id, under, p)))
            .on_click({
                let (id, reveal) = (id.clone(), hit.map(|h| h.item_id.clone()));
                cx.listener(move |this, event: &gpui_kit::ClickEvent, window, cx| {
                    let id = id.clone();
                    // Shift-click: every thread from the last one clicked to here.
                    let takes_range = this.is_picking || crate::theme::extras(cx);
                    if event.modifiers().shift && takes_range {
                        this.select_range(id, cx);
                        return;
                    }
                    if this.is_picking {
                        this.anchor = Some(id.clone());
                        this.picks_row(id, cx);
                        return;
                    }
                    this.multi.clear();
                    this.anchor = Some(id.clone());
                    // A closed one that a search found goes on.
                    if is_closed {
                        this.store
                            .update(cx, |s, cx| s.unarchive_thread(id.clone(), cx));
                        this.uncover(cx);
                        return;
                    }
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
                    this.uncover(cx);
                })
            })
            .when(!is_editing && !is_closed, |d| {
                d.on_drag(
                    DraggedThread {
                        id: id.clone(),
                        title: thread.title.clone(),
                    },
                    |d, _, _, cx| cx.new(|_| d.clone()),
                )
            });
        if bulk {
            // Part of a multi-selection: one menu for all of them.
            return side
                .context_menu(bulk_menu_items(self.multi.clone(), &self.store, view))
                .into_any_element();
        }
        if is_plain {
            return side
                .context_menu(side_menus::chat_menu(thread, &self.store, view))
                .into_any_element();
        }
        let rename = move |id, window: &mut Window, cx: &mut App| {
            _ = view.update(cx, |view, cx| view.start_rename(id, window, cx));
        };
        side.context_menu(thread_menu_items(thread, &self.store, rename))
            .into_any_element()
    }

    /// In the margin of a chat that others came from: folds them away, and says how many are.
    fn fold(&self, id: &ThreadId, under: side_lists::Under, p: &Palette) -> AnyElement {
        let (store, of) = (self.store.clone(), id.clone());
        let icon = match under.folded {
            true => IconName::ChevronRight,
            false => IconName::ChevronDown,
        };
        let text = match under.folded {
            true => format!("Show {} from it", under.count),
            false => "Hide those from it".to_owned(),
        };
        let said = text.clone();
        div()
            .id(SharedString::from(format!("fold-{id}")))
            .absolute()
            .left(px(-9.))
            .top_0()
            .bottom_0()
            .w(px(12.))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .text_color(p.faint_foreground)
            .hover(|d| d.text_color(p.foreground))
            .child(Icon::new(icon).xsmall())
            .tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(text.clone()).build(window, cx)
            })
            .claims_press()
            .says(said)
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                let of = of.clone();
                store.update(cx, |s, cx| s.set_thread_folded(of, !under.folded, cx));
            })
            .into_any_element()
    }

    /// The top strip: traffic lights or the app's name, and two buttons.
    fn sidebar_top(
        &self,
        phone: bool,
        p: &Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        h_flex()
            .id("sidebar-titlebar")
            .group("sidebar-top")
            .on_click(titlebar_double_click)
            .moves_window()
            .flex_none()
            .h(px(TOP))
            .pl(px(
                TRAFFIC_LIGHTS_INSET - if window_buttons::DRAWN { 2. } else { 0. }
            ))
            .pr(px(10.))
            .gap(px(4.))
            .items_center()
            .child(match window_buttons::DRAWN {
                // Right of the window's buttons, where the one that opens it is too.
                true => self.closes_sidebar(p, cx),
                false => ink::title(20.).child("Aere").into_any_element(),
            })
            .child(div().flex_1())
            .children((!window_buttons::DRAWN).then(|| {
                div()
                    .when(!phone && !window.last_input_was_touch(), |d| {
                        crate::reader::under_pointer(d, "sidebar-top")
                    })
                    .child(self.closes_sidebar(p, cx))
            }))
            .child(icon_button(
                "sidebar-search",
                "Search",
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
            .into_any_element()
    }

    fn closes_sidebar(&self, p: &Palette, cx: &Context<Self>) -> AnyElement {
        icon_button(
            "toggle-sidebar",
            "Hide the sidebar",
            IconName::PanelLeft,
            p,
            cx.listener(|this, _, _, cx| {
                this.sidebar_open = false;
                cx.notify();
            }),
        )
    }

    fn search_field(&self, p: &Palette, cx: &Context<Self>) -> Option<AnyElement> {
        let (search, _) = self.search.as_ref()?;
        Some(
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
                    Input::new(search)
                        .prefix(
                            Icon::new(IconName::Search)
                                .small()
                                .text_color(p.muted_foreground),
                        )
                        .cleanable(true),
                )
                .into_any_element(),
        )
    }

    /// Settings and scheduled work, and where this window is connected to
    /// when that isn't simply here.
    fn sidebar_foot(&self, p: &Palette, cx: &Context<Self>) -> AnyElement {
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
            .child(self.cue_button.clone())
            .child(
                div()
                    .relative()
                    .child(icon_button(
                        "settings",
                        "Settings",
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
            // (Today's app has none.)
            .when(theme::extras(cx), |d| {
                d.child(icon_button(
                    "sidebar-automations",
                    "Automations",
                    IconName::CalendarClock,
                    p,
                    cx.listener(|this, _, _, cx| {
                        if !this.store.read(cx).automations_open {
                            return this.open_automations(cx);
                        }
                        this.store.update(cx, |s, cx| {
                            s.automations_open = false;
                            cx.notify();
                        });
                    }),
                ))
            })
            .children(status.map(|status| {
                div()
                    .id("connected to")
                    .reads(status.clone())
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

/// Nothing, so high.
fn space(height: f32) -> gpui_kit::Div {
    div().flex_none().h(px(height))
}

/// What it goes by: one that isn't sent yet by what is typed so far.
fn chat_title(thread: &loft_protocol::Thread, store: &AppStore) -> String {
    match thread.draft_text() {
        Some(draft) if !thread.is_started() && thread.title == "New thread" => {
            draft.lines().next().unwrap_or(draft).trim().to_owned()
        }
        _ => store.title_of(thread),
    }
}

/// ···, with the menu a right-click has.
fn options_button(
    of: &str,
    id: &str,
    name: &str,
    hint: &'static str,
    menu: impl Fn(
        gpui_kit::component::menu::PopupMenu,
        &mut Window,
        &mut Context<gpui_kit::component::menu::PopupMenu>,
    ) -> gpui_kit::component::menu::PopupMenu
    + 'static,
    p: &Palette,
) -> AnyElement {
    use gpui_kit::component::menu::DropdownMenu as _;
    let button = buttons::glyph(SharedString::from(format!("options-{of}-{id}")))
        .xsmall()
        .w(px(26.))
        .h(px(22.))
        .child(
            div()
                .text_size(words(14.))
                .font_weight(FontWeight::BLACK)
                .text_color(p.foreground)
                .child("···"),
        )
        .tip(hint)
        .accessibility_label(format!("{name}, its menu"))
        .dropdown_menu_with_anchor(gpui_kit::Anchor::TopRight, menu);
    let button = div()
        .id(SharedString::from(format!("options-of-{of}-{id}")))
        .claims_press()
        .on_click(|_, _, cx| cx.stop_propagation())
        .child(button);
    #[cfg(all(test, feature = "test-support"))]
    let button = button.debug_selector(|| "options".into());
    button.into_any_element()
}

/// Still, unlike the one in the open chat: a list full of busy threads
/// costs no more to show than any other.
pub(crate) fn working(p: &Palette) -> AnyElement {
    ink::mark(&aere_ink::WORKING, p.muted_foreground)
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
