// Changed for Aere Agents: new here.
//! The person's machines on the window's left side: each one's heading, and a line down what is on it. While another one is connected, this
//! one has a heading too, in the place of "Projects" and "Chats".

use super::super::side_lists::{Lists, Row, in_sight};
use super::super::side_rows::{self, SideRow, more_row, side_row, words};
use super::super::sidebar_keys::Stop;
use super::super::*;
use super::said;
use super::*;
use crate::buttons::{self, Tip as _};
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::{Div, Hsla};
use std::cell::Cell;
use std::rc::Rc;

/// A heading's height, and the step from one row to the next.
const HEADING: f32 = 27.;
const STEP: f32 = side_rows::ROW + side_rows::GAP;
/// Over each other machine, and between one's projects and its chats.
const APART: f32 = 12.;
const PART: f32 = 5.;
/// The line stands under the middle of the machine's picture, and the rows this far in.
const LINE: f32 = 17.;
const INDENT: f32 = 21.;
/// The chats listed under a machine before "Show 12 more".
pub(in super::super) const FEW: usize = 4;
/// So much above and below what is in sight is built too.
const SPARE: f32 = 500.;

#[derive(Default)]
struct Moves {
    body: Slide,
    rest: Slide,
    /// How far each has come out in this frame.
    body_open: f32,
    rest_open: f32,
    /// How far down the list the chats behind "Show 12 more" begin, as last laid out.
    rest_at: Rc<Cell<Option<f32>>>,
}

/// The machines' part of the left side, in one window.
#[derive(Default)]
pub(in super::super) struct Side {
    /// The machines whose chats are all listed.
    more: HashSet<String>,
    moves: HashMap<String, Moves>,
}

/// Everything a heading says.
struct Heading {
    id: String,
    name: SharedString,
    kind: String,
    /// `None`: this computer.
    is_on: Option<bool>,
    status: SharedString,
    is_folded: bool,
    is_empty: bool,
    hidden_needs: usize,
    has_plus: bool,
    has_terminals: bool,
}

fn needs(machine: &Machine) -> (usize, usize) {
    let of_projects = machine.projects.iter().map(|p| p.needs_you as usize).sum();
    let of_chats = machine.chats.iter().filter(|c| c.needs_you()).count();
    (of_projects, of_chats)
}

/// Those that wait for the person first, then the one used last. One without a time was just opened.
pub(super) fn in_order(chats: &[MachineChat]) -> Vec<&MachineChat> {
    let mut chats: Vec<_> = chats.iter().collect();
    chats.sort_by_key(|c| {
        (
            !c.needs_you(),
            std::cmp::Reverse(c.at_ms.unwrap_or(i64::MAX)),
        )
    });
    chats
}

fn line_color(p: &Palette) -> Hsla {
    gpui_kit::rgb(if p.dark { 0x6A675F } else { 0xA9A499 }).into()
}

/// The line beside the rows of a machine. Dashed: it can't be reached now.
fn line(is_dashed: bool, p: &Palette) -> AnyElement {
    let color = line_color(p);
    let line = if is_dashed {
        gpui_kit::canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                let every = STEP / 4.;
                let sight = window.content_mask().bounds;
                let (top, end) = (f32::from(bounds.top()), f32::from(bounds.bottom()));
                let seen = f32::from(sight.top()).max(top)..f32::from(sight.bottom()).min(end);
                let mut at = ((seen.start - top) / every).floor().max(0.);
                while top + at * every + 4.4 <= seen.end {
                    let dash = gpui_kit::Bounds::new(
                        gpui_kit::point(bounds.left(), px(top + at * every + 2.)),
                        gpui_kit::size(px(1.9), px(4.4)),
                    );
                    window.paint_quad(gpui_kit::fill(dash, color).corner_radii(px(0.95)));
                    at += 1.;
                }
            },
        )
        .size_full()
        .into_any_element()
    } else {
        let thread = Palette {
            foreground: color,
            ..p.clone()
        };
        ink::rule(&thread)
    };
    div()
        .absolute()
        .left(px(LINE))
        .top_0()
        .bottom(px(4. + side_rows::GAP))
        .w(px(1.9))
        .child(line)
        .into_any_element()
}

/// Rows that come and go together: what stands under them closes over them, or uncovers them.
fn curtain(rows: impl IntoElement, height: f32, open: f32) -> Div {
    div()
        .flex_none()
        .w_full()
        .when(open < 1., |d| d.h(px(height * open)).overflow_hidden())
        .child(rows)
}

impl WorkspaceView {
    /// What opens or closes moves on by a frame. Before the left side is drawn.
    pub(in super::super) fn move_machines(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let home = self.store.read(cx).paths().home.clone();
        load_folds(&home, cx);
        let store = self.store.read(cx);
        let is_searching = !self.query.is_empty();
        let Side { more, moves } = &mut self.there.side;
        let machines = store.other_machines.all.iter().map(|m| m.id.as_str());
        let ids: Vec<&str> = std::iter::once(HERE).chain(machines).collect();
        moves.retain(|id, _| ids.contains(&id.as_str()));
        more.retain(|id| ids.contains(&id.as_str()));
        for id in ids {
            let moves = moves.entry(id.to_owned()).or_default();
            let is_open = is_searching || !store.is_folded(id, cx);
            moves.body_open = moves.body.update(is_open, window, cx);
            let shows_all = is_searching || more.contains(id);
            moves.rest_open = moves.rest.update(shows_all, window, cx);
        }
    }

    fn moves(&self, machine: &str) -> (f32, f32) {
        let moves = self.there.side.moves.get(machine);
        moves.map_or((1., 1.), |m| (m.body_open, m.rest_open))
    }

    /// This computer's rows are folded away, and nothing of them is seen.
    pub(in super::super) fn is_shut(&self) -> bool {
        self.moves(HERE).0 <= 0.
    }

    /// Of this many chats of this computer so many have a row.
    pub(in super::super) fn seen_here(&self, all: usize) -> usize {
        self.seen_of(HERE, all)
    }

    fn seen_of(&self, machine: &str, all: usize) -> usize {
        let shows_all = !self.query.is_empty() || self.there.side.more.contains(machine);
        if shows_all { all } else { all.min(FEW) }
    }

    /// What the other machines' rows stand for, from top to bottom, without those that are folded away.
    pub(in super::super) fn places_seen(&self, cx: &App) -> Vec<Place> {
        let store = self.store.read(cx);
        let mut seen = Vec::new();
        for machine in &store.other_machines.all {
            if self.query.is_empty() && store.is_folded(&machine.id, cx) {
                continue;
            }
            let (projects, chats) = self.listed_there(machine);
            let place = |what| Place {
                machine: machine.id.clone(),
                what,
            };
            seen.extend(projects.into_iter().map(|p| {
                place(What::Project {
                    id: p.id.clone(),
                    thread: None,
                })
            }));
            let few = self.seen_of(&machine.id, chats.len());
            let chats = chats.into_iter().take(few);
            seen.extend(chats.map(|c| place(What::Chat { id: c.id.clone() })));
        }
        seen
    }

    /// Its projects and chats that have a row: all, or what a search finds.
    fn listed_there<'a>(
        &self,
        machine: &'a Machine,
    ) -> (Vec<&'a MachineProject>, Vec<&'a MachineChat>) {
        let is_searching = !self.query.is_empty();
        let finds = |name: &str| !is_searching || name.to_lowercase().contains(&self.query);
        let projects = (machine.projects.iter())
            .filter(|p| finds(&p.name) || p.threads.iter().any(|t| finds(&t.title)))
            .collect();
        let mut chats = in_order(&machine.chats);
        chats.retain(|c| finds(&c.title));
        (projects, chats)
    }

    /// Whether the left side is sorted by machine.
    pub(in super::super) fn has_machines(&self, cx: &App) -> bool {
        !self.store.read(cx).other_machines.all.is_empty()
    }

    /// This computer's heading, with what is on it: `projects` that are `projects_height` high, and of its chats those `chats` makes for how
    /// many there are to be. `heights` are the chats' own. `has_away`: what was put away has its row among the projects.
    #[allow(clippy::too_many_arguments)]
    pub(in super::super) fn this_machine(
        &self,
        lists: &Lists,
        projects: (Div, f32),
        has_away: bool,
        heights: impl Fn(usize) -> f32,
        chats: impl FnOnce(usize) -> Div,
        p: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let store = self.store.read(cx);
        let there = &store.other_machines;
        let (body_open, rest_open) = self.moves(HERE);
        let all = lists.chats.len();
        let waiting = |rows: &[Row]| rows.iter().filter(|r| r.thread.needs_person()).count();
        let is_folded = self.query.is_empty() && store.is_folded(HERE, cx);
        let in_projects: usize = lists.projects.iter().map(|of| of.needs).sum();
        let heading = Heading {
            id: HERE.into(),
            name: match there.here.is_empty() {
                true => format!("This {}", said::THIS).into(),
                false => there.here.clone(),
            },
            kind: there.here_kind.clone(),
            is_on: None,
            status: "".into(),
            is_folded,
            is_empty: lists.projects.is_empty() && !has_away && all == 0,
            hidden_needs: match is_folded {
                true => in_projects + waiting(&lists.chats),
                false => 0,
            },
            has_plus: true,
            has_terminals: false,
        };
        let body = (body_open > 0. && !heading.is_empty).then(|| {
            let has_more = self.query.is_empty() && all > FEW;
            let shows_all = !has_more || self.there.side.more.contains(HERE);
            let (projects, projects_height) = projects;
            let part = if projects_height > 0. && all > 0 {
                PART
            } else {
                0.
            };
            let mut height = projects_height + part;
            let mut rows = v_flex().relative().pl(px(INDENT)).child(line(false, p));
            rows = rows.child(projects).child(div().flex_none().h(px(part)));
            if all > 0 {
                let few = heights(FEW.min(all));
                let rest = if has_more { heights(all) - few } else { 0. };
                let is_out = rest_open > 0. || !has_more;
                let chats = chats(if is_out { all } else { FEW });
                let open = if has_more {
                    few + rest * rest_open
                } else {
                    heights(all)
                };
                height += open;
                let is_cut = has_more && rest_open < 1.;
                rows = rows.child(
                    div()
                        .flex_none()
                        .when(is_cut, |d| d.h(px(open)).overflow_hidden())
                        .child(chats),
                );
            }
            if has_more {
                let (hidden, needs) = match shows_all {
                    true => (0, 0),
                    false => (all - FEW, waiting(&lists.chats[FEW..])),
                };
                rows = rows.child(self.more(HERE, hidden, needs, p, cx));
                height += STEP;
            }
            curtain(rows, height, body_open)
        });
        v_flex()
            .flex_none()
            .child(self.heading(heading, p, cx))
            .children(body)
    }

    /// "Show 12 more", or "Show less".
    fn more(
        &self,
        machine: &str,
        hidden: usize,
        needs: usize,
        p: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let title = match hidden {
            0 => "Show less".to_owned(),
            hidden => format!("Show {hidden} more"),
        };
        let row = more_row(
            format!("more-on-{machine}"),
            title,
            hidden == 0,
            needs,
            0.,
            p,
        );
        #[cfg(all(test, feature = "test-support"))]
        let row = row.debug_selector(|| "more chats".into());
        let machine = machine.to_owned();
        let row = row.on_click(cx.listener(move |this, _, _, cx| {
            let more = &mut this.there.side.more;
            if !more.remove(&machine) {
                more.insert(machine.clone());
            }
            cx.notify();
        }));
        div()
            .flex_none()
            .pb(px(side_rows::GAP))
            .child(row)
            .into_any_element()
    }

    /// Every other machine, with what is on it.
    pub(in super::super) fn other_machines(
        &self,
        p: &Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let machines = self.store.read(cx).other_machines.all.iter();
        machines
            .filter_map(|machine| self.machine(machine, p, window, cx))
            .collect()
    }

    fn machine(
        &self,
        machine: &Machine,
        p: &Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let is_searching = !self.query.is_empty();
        let (projects, chats) = self.listed_there(machine);
        if is_searching && projects.is_empty() && chats.is_empty() {
            return None;
        }
        let is_on = machine.is_on();
        let is_folded = !is_searching && self.store.read(cx).is_folded(&machine.id, cx);
        let (of_projects, of_chats) = needs(machine);
        let needs_of = |needs: usize| if is_on { needs } else { 0 };
        let heading = Heading {
            id: machine.id.clone(),
            name: machine.name.clone().into(),
            kind: machine.kind.clone(),
            is_on: Some(is_on),
            status: said::beside_name(machine).into(),
            is_folded,
            is_empty: projects.is_empty() && chats.is_empty(),
            hidden_needs: needs_of(if is_folded { of_projects + of_chats } else { 0 }),
            has_plus: is_on,
            has_terminals: super::terminals::is_offered(machine),
        };

        let has_more = !is_searching && chats.len() > FEW;
        let shows_all = !has_more || self.there.side.more.contains(&machine.id);
        let (body_open, rest_open) = self.moves(&machine.id);
        let (few, rest) = chats.split_at(if has_more { FEW } else { chats.len() });
        let between = if projects.is_empty() || chats.is_empty() {
            0.
        } else {
            PART
        };
        let rest_height = rest.len() as f32 * STEP * rest_open;
        let rows = projects.len() + few.len() + usize::from(has_more);
        let height = rows as f32 * STEP + between + rest_height;
        let body = (body_open > 0. && !heading.is_empty).then(|| {
            let mut rows = v_flex().relative().pl(px(INDENT)).child(line(!is_on, p));
            for project in projects {
                rows = rows.child(self.project_there(machine, project, p, window, cx));
            }
            rows = rows.child(div().flex_none().h(px(between)));
            for chat in few {
                rows = rows.child(self.chat_there(machine, chat, p, window, cx));
            }
            if rest_open > 0. && !rest.is_empty() {
                let made = self.rest(machine, rest, p, window, cx);
                rows = rows.child(curtain(made, rest.len() as f32 * STEP, rest_open));
            }
            if has_more {
                let (hidden, needs) = match shows_all {
                    true => (0, 0),
                    false => (rest.len(), rest.iter().filter(|c| c.needs_you()).count()),
                };
                rows = rows.child(self.more(&machine.id, hidden, needs_of(needs), p, cx));
            }
            curtain(rows, height, body_open)
        });
        let ask = (machine.browser_ask.as_ref())
            .map(|ask| browser_ask::card(&self.store, machine, ask, p));
        let row = v_flex()
            .flex_none()
            .mt(px(APART))
            .child(self.heading(heading, p, cx))
            .children(ask)
            .children(body);
        Some(row.into_any_element())
    }

    /// The chats behind "Show 12 more": however many there are, only those in sight are built.
    fn rest(
        &self,
        machine: &Machine,
        chats: &[&MachineChat],
        p: &Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let moves = self.there.side.moves.get(&machine.id);
        let at = moves.map(|m| m.rest_at.clone()).unwrap_or_default();
        let scroll = self.side_scroll.clone();
        let mut sight = f32::from(scroll.bounds().size.height);
        if sight <= 0. {
            sight = f32::from(window.viewport_size().height);
        }
        let from = -f32::from(scroll.offset().y) - at.get().unwrap_or_default();
        let sizes = chats.iter().map(|_| STEP);
        let (built, before, after) = in_sight(sizes, from..from + sight, SPARE);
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
        v_flex()
            .relative()
            .child(place.absolute().top_0().left_0().size_0())
            .child(div().flex_none().h(px(before)))
            .children(
                chats[built]
                    .iter()
                    .map(|c| self.chat_there(machine, c, p, window, cx)),
            )
            .child(div().flex_none().h(px(after)))
    }

    fn project_there(
        &self,
        machine: &Machine,
        project: &MachineProject,
        p: &Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let is_on = machine.is_on();
        let place = Place {
            machine: machine.id.clone(),
            what: What::Project {
                id: project.id.clone(),
                thread: None,
            },
        };
        let is_open = self.store.read(cx).place_shown().is_some_and(|open| {
            let is_it = matches!(&open.what, What::Project { id, .. } if *id == project.id);
            is_it && open.machine == machine.id
        });
        let row = side_row(
            SideRow {
                needs: if is_on { project.needs_you as usize } else { 0 },
                is_open,
                is_faded: !is_on,
                ..SideRow::new(
                    format!("there-{}-{}", machine.id, project.id),
                    page::project_picture(project, 22., p),
                    project.name.clone(),
                )
            },
            p,
        );
        #[cfg(all(test, feature = "test-support"))]
        let row = {
            let (name, on) = (project.name.clone(), machine.name.clone());
            row.debug_selector(move || format!("project {name} on {on}"))
        };
        let menu = dialogs::project_menu(&self.store, machine, project);
        let stop = Stop::There(place.clone());
        let row = self.with_keys(row, stop, &project.name, p, window, cx);
        stands(self.opens(row, place, cx).context_menu(menu))
    }

    fn chat_there(
        &self,
        machine: &Machine,
        chat: &MachineChat,
        p: &Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let is_on = machine.is_on();
        let place = Place {
            machine: machine.id.clone(),
            what: What::Chat {
                id: chat.id.clone(),
            },
        };
        let title = match chat.title.is_empty() {
            true => "New chat".into(),
            false => SharedString::from(chat.title.clone()),
        };
        let row = side_row(
            SideRow {
                detail: (chat.at_ms).map(|at| side_rows::ago(at, now_ms()).into()),
                needs: usize::from(is_on && chat.needs_you()),
                is_open: self.store.read(cx).place_shown() == Some(&place),
                is_faded: !is_on,
                ..SideRow::new(
                    format!("there-{}-{}", machine.id, chat.id),
                    crate::brand::agent_logo(chat.agent.as_str(), px(16.), p),
                    title,
                )
            },
            p,
        );
        #[cfg(all(test, feature = "test-support"))]
        let row = {
            let (title, on) = (chat.title.clone(), machine.name.clone());
            row.debug_selector(move || format!("chat {title} on {on}"))
        };
        let stop = Stop::There(place.clone());
        let row = self.with_keys(row, stop, &chat.title, p, window, cx);
        stands(self.opens(row, place, cx))
    }

    fn opens(
        &self,
        row: gpui_kit::Stateful<Div>,
        place: Place,
        cx: &Context<Self>,
    ) -> gpui_kit::Stateful<Div> {
        row.on_click(cx.listener(move |this, _, _, cx| {
            this.ends_picking();
            this.store
                .update(cx, |s, cx| s.open_place(place.clone(), cx));
            this.uncover(cx);
        }))
    }

    /// A machine's name, with its picture and how it is. A press folds what is under it away.
    fn heading(&self, of: Heading, p: &Palette, cx: &Context<Self>) -> AnyElement {
        let group = SharedString::from(format!("machine-{}", of.id));
        let is_on = of.is_on.unwrap_or(true);
        let has_status = !of.status.is_empty();
        let picture = div()
            .relative()
            .flex_none()
            .w(px(24.))
            .child(
                div()
                    .when(!is_on, |d| d.opacity(0.55))
                    .child(picture::picture(&of.kind, &of.name, 24., p.dark)),
            )
            .when(of.is_on == Some(true), |d| {
                let moss = if p.dark { 0x3C6A4C } else { 0x2C5C3B };
                d.child(
                    div()
                        .absolute()
                        .right(px(-2.))
                        .bottom(px(-1.))
                        .size(px(8.6))
                        .rounded_full()
                        .border(px(1.6))
                        .border_color(p.sidebar)
                        .bg(gpui_kit::rgb(moss)),
                )
            });
        // (Seen under the pointer, and always while it stands for something that is hidden.)
        let chevron = (!of.is_empty).then(|| {
            let way = match of.is_folded {
                true => &aere_ink::CHEVRON_RIGHT,
                false => &aere_ink::CHEVRON_DOWN,
            };
            div()
                .flex_none()
                .when(!of.is_folded, |d| {
                    crate::reader::under_pointer(d, group.clone())
                })
                .child(ink::mark(way, p.muted_foreground))
        });
        let tip = match (of.is_on, has_status) {
            (None, _) => format!("This {}", said::THIS),
            (_, false) => format!("{} is connected", of.name),
            (_, true) => format!("{}: {}", of.name, of.status),
        };
        let status = has_status.then(|| {
            let id = of.id.clone();
            div()
                .id(SharedString::from(format!("machine-status-{}", of.id)))
                .flex_1()
                .min_w_0()
                .truncate()
                .text_right()
                .text_size(words(11.))
                .font_weight(FontWeight::NORMAL)
                .text_color(p.muted_foreground)
                .says(of.status.clone())
                .child(of.status.clone())
                .claims_press()
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.look_after(&id, window, cx)
                }))
        });
        let plus = of.has_plus.then(|| self.plus(&of, p, cx));
        let terminal = of.has_terminals.then(|| self.terminal(&of, p, cx));
        let (id, is_empty, is_folded) = (of.id.clone(), of.is_empty, of.is_folded);
        let row = h_flex()
            .id(SharedString::from(format!("machine-head-{}", of.id)))
            .group(group)
            .relative()
            .flex_none()
            .h(px(HEADING))
            .pl(px(5.))
            .items_center()
            .cursor_pointer()
            .unfolds(of.name.clone(), !is_folded && !is_empty)
            .when(of.hidden_needs > 0, |d| {
                d.aria_value(side_rows::needs_you(of.hidden_needs))
            })
            .text_size(words(12.5))
            .font_weight(FontWeight::BOLD)
            .child(picture)
            .child(
                h_flex()
                    .ml(px(7.))
                    .min_w_0()
                    .gap(px(3.))
                    .items_center()
                    .map(|d| match has_status {
                        true => d.flex_none().max_w(gpui_kit::relative(0.6)),
                        false => d.flex_1(),
                    })
                    .child(div().min_w_0().truncate().child(of.name.clone()))
                    .children(chevron),
            )
            .children(status.map(|status| status.ml(px(6.)).mr(px(4.))))
            .children(side_rows::badge(of.hidden_needs, p).map(|b| b.ml(px(4.))))
            .children(terminal)
            .children(plus)
            .tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                match is_empty {
                    // (There is nothing to fold.)
                    true if id == HERE => return,
                    true => return this.look_after(&id, window, cx),
                    false => {}
                }
                let id = id.clone();
                this.store
                    .update(cx, |s, cx| s.fold_machine(&id, !is_folded, cx));
            }));
        #[cfg(all(test, feature = "test-support"))]
        let row = {
            let name = of.name.clone();
            row.debug_selector(move || format!("machine {name}"))
        };
        let store = self.store.read(cx);
        match store.other_machines.get(&of.id) {
            Some(machine) => row
                .context_menu(dialogs::machine_menu(
                    &self.store,
                    machine,
                    cx.entity().downgrade(),
                ))
                .into_any_element(),
            None => row.into_any_element(),
        }
    }

    /// The machine's terminals, on their own page.
    fn terminal(&self, of: &Heading, p: &Palette, cx: &Context<Self>) -> AnyElement {
        let id = of.id.clone();
        let button = buttons::glyph(SharedString::from(format!("machine-terminal-{}", of.id)))
            .xsmall()
            .size(px(26.))
            .child(ink::mark(&aere_ink::TERMINAL, p.foreground))
            .tip(format!("Terminal on {}", of.name))
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.open_terminals_there(&id, window, cx);
            }));
        #[cfg(all(test, feature = "test-support"))]
        let button = {
            let name = of.name.clone();
            button.debug_selector(move || format!("terminals of {name}"))
        };
        div().flex_none().child(button).into_any_element()
    }

    /// The + of a heading: what can be started there.
    fn plus(&self, of: &Heading, p: &Palette, cx: &Context<Self>) -> AnyElement {
        let menu = dialogs::new_menu(&self.store, &of.id, cx.entity().downgrade());
        let button = buttons::glyph(SharedString::from(format!("machine-plus-{}", of.id)))
            .xsmall()
            .size(px(26.))
            .child(ink::mark(&aere_ink::PLUS, p.foreground))
            .tip(format!("New chat or project on {}", of.name))
            .dropdown_menu_with_anchor(gpui_kit::Anchor::TopRight, menu);
        let button = div()
            .id(SharedString::from(format!("machine-plus-of-{}", of.id)))
            .flex_none()
            .claims_press()
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(button);
        #[cfg(all(test, feature = "test-support"))]
        let button = {
            let name = of.name.clone();
            button.debug_selector(move || format!("new on {name}"))
        };
        button.into_any_element()
    }

    /// What is wrong with a machine was pressed: what helps against it happens, or shows.
    fn look_after(&mut self, machine: &str, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let Some(found) = store.other_machines.get(machine) else {
            return;
        };
        match said::help(found, now_ms()) {
            Some(help) => dialogs::help(&self.store, machine, help, window, cx),
            None => crate::settings::open(
                self.store.clone(),
                Some(crate::settings::Section::Machines),
                cx,
            ),
        }
    }
}

/// With what is left under it.
fn stands(row: impl IntoElement) -> AnyElement {
    div()
        .flex_none()
        .pb(px(side_rows::GAP))
        .child(row)
        .into_any_element()
}
