// Changed for Aere Agents: new here.
//! What a window shows of deleting: the question before it, where Undo wouldn't bring everything back, and the line with Undo after it.
//! `store/deleting.rs` does it.

pub(crate) mod words;

use super::{CloseInnermost, WorkspaceView};
use crate::buttons::{self, Fits as _};
use crate::ink;
use crate::press::ClaimsPress as _;
use crate::reader::Says as _;
use crate::store::AppStore;
use crate::store::deleting::{Going, Gone, asks_before};
use crate::theme::Palette;
use aere_ink::Corners;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, Bounds, Context, Entity, FocusHandle, Focusable as _, FontWeight,
    InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, ParentElement as _, Pixels,
    Point, Render, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task,
    Window, canvas, div, prelude::FluentBuilder as _, px,
};
use loft_protocol::{DeletionId, Doomed, ThreadId};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use web_time::{Duration, Instant};
use words::Called;

/// So many lines with Undo are there at once; the oldest makes room.
const MOST: usize = 3;
/// From one to the next above it.
const ROW: f32 = 58.;
const HEIGHT: f32 = 46.;
/// How far the paper's shadow falls.
const SHADE: f32 = 3.;
/// So long a question takes no yes: the press was meant for what was there before it.
const EARLY: Duration = Duration::from_millis(700);

const RISES: Duration = Duration::from_millis(450);
const LEAVES: Duration = Duration::from_millis(180);
const STRIKE_AFTER: Duration = Duration::from_millis(150);
const STRIKE: Duration = Duration::from_millis(220);

const SHOW_COPIES: &str = if cfg!(target_os = "macos") {
    "Show in Finder"
} else {
    "Show in Folder"
};

/// Where the page and the message boxes on it were drawn last: the lines stand over them.
#[derive(Default)]
pub(crate) struct Place {
    last: RefCell<Drawn>,
    now: RefCell<Drawn>,
}

#[derive(Debug, Clone, Default, PartialEq)]
struct Drawn {
    page: Option<Bounds<Pixels>>,
    boxes: Vec<Bounds<Pixels>>,
}

impl Place {
    /// A frame begins: what is on it says so again.
    pub(crate) fn next_frame(&self) {
        self.last.replace(self.now.take());
    }

    /// The element it is in is the page.
    pub(crate) fn page(self: &Rc<Self>) -> AnyElement {
        let place = self.clone();
        canvas(
            move |bounds, _, _| place.now.borrow_mut().page = Some(bounds),
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .into_any_element()
    }

    /// The element it is in is a message box.
    pub(crate) fn message_box(self: &Rc<Self>) -> AnyElement {
        let place = self.clone();
        let there = div().absolute().top_0().left_0().size_full();
        #[cfg(all(test, feature = "test-support"))]
        let there = there.debug_selector(|| "message box".into());
        let note = canvas(
            move |bounds, _, _| place.now.borrow_mut().boxes.push(bounds),
            |_, _, _, _| {},
        );
        there.child(note.size_full()).into_any_element()
    }

    /// The page, up to 6 below the upper edge of a box that a line at its foot would cover.
    fn anchor(&self, window: &Window) -> Bounds<Pixels> {
        let whole = Bounds::new(Point::default(), window.viewport_size());
        self.last.borrow().anchor(whole)
    }
}

impl Drawn {
    fn anchor(&self, whole: Bounds<Pixels>) -> Bounds<Pixels> {
        let mut page = self.page.unwrap_or(whole);
        let line = px(HEIGHT + SHADE);
        let mut boxes = self.boxes.clone();
        boxes.sort_by_key(|b| std::cmp::Reverse(b.top()));
        for over in boxes {
            let mut foot = page;
            foot.origin.y = page.bottom() - px(16.) - line;
            foot.size.height = line;
            foot.origin.x += px(20.);
            foot.size.width = (page.size.width - px(40.)).max(px(0.));
            let height = over.top() + px(6.) - page.top();
            if over.intersects(&foot) && height >= line + px(32.) {
                page.size.height = height;
            }
        }
        page
    }
}

/// A question that waits for the person.
struct Ask {
    going: Vec<Going>,
    /// Where the pointer was.
    at: Point<Pixels>,
    since: Instant,
    keep_copies: bool,
    /// What had the keys before.
    before: Option<FocusHandle>,
}

impl Ask {
    /// A whole project has a sheet of its own.
    fn sheet(&self) -> Option<(words::Sheet, &loft_protocol::ProjectId)> {
        match &self.going[..] {
            [
                Going {
                    what: Doomed::Project { project_id },
                    called: Called::Project { name },
                    takes,
                    ..
                },
            ] => Some((words::sheet(name, takes), project_id)),
            _ => None,
        }
    }

    /// All that it says, in a line.
    fn told(&self) -> String {
        let Some((sheet, _)) = self.sheet() else {
            return words::question(&self.going);
        };
        let mut said = vec![sheet.title];
        said.push(format!("This deletes: {}.", sheet.deletes.join(", ")));
        said.push(format!("This keeps: {}.", sheet.keeps.join(", ")));
        said.extend(sheet.warning);
        if let Some((over, copies)) = sheet.copies {
            said.push(format!("{over}: {}.", copies.join(", ")));
        }
        said.join(" ")
    }
}

struct Toast {
    gone: Gone,
    /// From the bottom, counted in lines.
    row: usize,
    since: Instant,
    leaves: Option<Instant>,
}

pub(crate) struct DeletingView {
    store: Entity<AppStore>,
    focus: FocusHandle,
    place: Rc<Place>,
    ask: Option<Ask>,
    /// The newest at the end.
    toasts: Vec<Toast>,
    /// Those that had a line, and can still be brought back.
    had: Vec<DeletionId>,
    /// Until a number on one of them changes. Without them nothing runs.
    ticks: Option<Task<()>>,
    _sub: Subscription,
}

impl DeletingView {
    pub(crate) fn new(
        store: Entity<AppStore>,
        place: Rc<Place>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let _sub = cx.observe(&store, |this, _, cx| this.follow(cx));
        let mut this = Self {
            store,
            focus: cx.focus_handle(),
            place,
            ask: None,
            toasts: Vec::new(),
            had: Vec::new(),
            ticks: None,
            _sub,
        };
        this.follow(cx);
        this
    }

    /// Whether no confirmation sheet, toast, or countdown timer is active.
    pub(super) fn is_idle(&self) -> bool {
        self.ask.is_none() && self.toasts.is_empty() && self.ticks.is_none()
    }

    // -- the question ------------------------------------------------------------

    pub(super) fn ask(&mut self, going: Vec<Going>, window: &mut Window, cx: &mut Context<Self>) {
        if going.is_empty() {
            return;
        }
        // One question at a time: the new one takes the other's place, which is a no.
        let before = match self.ask.take() {
            Some(ask) => ask.before,
            None => window.focused(cx),
        };
        self.ask = Some(Ask {
            going,
            at: window.mouse_position(),
            since: cx.background_executor().now(),
            keep_copies: true,
            before,
        });
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Ask> {
        let ask = self.ask.take()?;
        if self.focus.contains_focused(window, cx)
            && let Some(before) = &ask.before
        {
            before.focus(window, cx);
        }
        cx.notify();
        Some(ask)
    }

    fn yes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        if (self.ask.as_ref()).is_none_or(|ask| now.duration_since(ask.since) < EARLY) {
            return;
        }
        if let Some(ask) = self.close(window, cx) {
            let keep = ask.keep_copies;
            self.store
                .update(cx, |store, cx| store.delete_told(ask.going, keep, cx));
        }
    }

    fn buttons(
        &self,
        yes: SharedString,
        height: f32,
        widths: (f32, f32),
        gap: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let cancel = buttons::soft("delete-cancel");
        let sure = buttons::sure("delete-yes");
        #[cfg(all(test, feature = "test-support"))]
        let (cancel, sure) = (
            cancel.debug_selector(|| "delete cancel".into()),
            sure.debug_selector(|| "delete yes".into()),
        );
        h_flex()
            .justify_end()
            .gap(px(gap))
            .child(
                cancel
                    .h(px(height))
                    .min_w(px(widths.0))
                    .label("Cancel")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close(window, cx);
                    })),
            )
            .child(
                sure.h(px(height))
                    .min_w(px(widths.1))
                    .label(yes)
                    .on_click(cx.listener(|this, _, window, cx| this.yes(window, cx))),
            )
    }

    fn render_question(
        &self,
        ask: &Ask,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let question = words::question(&ask.going);
        let (asked, more) = words::split(&question);
        let words = div().line_height(px(18.)).child(
            gpui_kit::StyledText::new(question.clone()).with_highlights([
                (
                    0..asked.len(),
                    gpui_kit::HighlightStyle {
                        font_weight: Some(FontWeight::SEMIBOLD),
                        ..Default::default()
                    },
                ),
                (
                    asked.len()..asked.len() + more.len(),
                    gpui_kit::HighlightStyle {
                        color: Some(p.muted_foreground),
                        ..Default::default()
                    },
                ),
            ]),
        );
        let card = v_flex();
        #[cfg(all(test, feature = "test-support"))]
        let card = card.debug_selector(|| "delete question".into());
        let card = card
            .relative()
            .occlude()
            .w(px(300.))
            .p(px(14.))
            .gap(px(14.))
            .rounded(px(Corners::Card.radius()))
            .bg(p.background)
            .shadow_lg()
            .text_size(px(13.))
            .text_color(p.foreground)
            .child(ink::outline(Corners::Card, p.foreground))
            .child(words)
            .child(self.buttons(words::yes(&ask.going).into(), 28., (80., 80.), 8., cx));
        // Under the pointer, and not with a button right at it.
        let at = ask.at + gpui_kit::point(px(-150.), px(12.));
        gpui_kit::anchored()
            .position(at)
            .snap_to_window_with_margin(px(8.))
            .child(card)
    }

    fn render_sheet(
        &self,
        ask: &Ask,
        sheet: words::Sheet,
        project: &loft_protocol::ProjectId,
        p: &Palette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let project = {
            let store = self.store.read(cx);
            let mut projects = store.workspace.projects.iter();
            projects.find(|it| &it.id == project).cloned()
        };
        let quiet = p.muted_foreground;
        let heading = |text: &'static str| {
            div()
                .h(px(22.))
                .line_height(px(14.))
                .text_size(px(11.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(quiet)
                .child(text)
        };
        let line = |text: &String, mark: &'static aere_ink::Piece| {
            h_flex()
                .h(px(23.))
                .gap(px(8.))
                .items_center()
                .child(div().w(px(14.)).child(ink::mark(mark, quiet)))
                .child(div().min_w_0().truncate().child(text.clone()))
        };
        let title = h_flex()
            .h(px(44.))
            .items_start()
            .gap(px(10.))
            .children(project.map(|it| crate::project_icon::badge(&it, 28., p)))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .line_height(px(28.))
                    .text_size(px(19.))
                    .font_weight(FontWeight::BOLD)
                    .child(sheet.title.clone()),
            );
        let warning = sheet.warning.clone().map(|warning| {
            h_flex()
                .relative()
                .mt(px(10.))
                .min_h(px(36.))
                .px(px(12.))
                .py(px(9.))
                .gap(px(10.))
                .items_start()
                .text_color(p.warning)
                .rounded(px(6.))
                .border_1()
                .border_color(p.warning)
                .child(ink::mark(&aere_ink::CAREFUL, p.warning))
                .child(div().min_w_0().line_height(px(18.)).child(warning))
        });
        let copies = sheet.copies.clone().map(|(heading, lines)| {
            let keeps = ask.keep_copies;
            let keep = h_flex().id("keep-copies");
            #[cfg(all(test, feature = "test-support"))]
            let keep = keep.debug_selector(|| "keep copies".into());
            v_flex()
                .mt(px(12.))
                .p(px(12.))
                .rounded(px(6.))
                .bg(p.foreground.opacity(0.05))
                .child(div().h(px(24.)).line_height(px(18.)).child(heading))
                .children(lines.into_iter().map(|line| {
                    div()
                        .h(px(20.))
                        .line_height(px(16.))
                        .text_size(px(12.))
                        .text_color(quiet)
                        .truncate()
                        .child(line)
                }))
                .child(
                    keep.mt(px(6.))
                        .gap(px(8.))
                        .items_center()
                        .cursor_pointer()
                        .claims_press()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(
                            div()
                                .size(px(16.))
                                .rounded(px(4.))
                                .border_1()
                                .border_color(p.foreground)
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(keeps, |d| d.child(ink::mark(&aere_ink::KEPT, p.foreground))),
                        )
                        .says(sheet.keep.clone())
                        .role(gpui_kit::Role::CheckBox)
                        .aria_toggled(keeps.into())
                        .child(sheet.keep.clone())
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(ask) = &mut this.ask {
                                ask.keep_copies = !ask.keep_copies;
                            }
                            cx.notify();
                        })),
                )
        });
        let card = v_flex().id("delete-project");
        #[cfg(all(test, feature = "test-support"))]
        let card = card.debug_selector(|| "delete sheet".into());
        let room = window.viewport_size();
        let paper = card
            .p(px(24.))
            .max_h((room.height - px(48.)).max(px(120.)))
            .overflow_y_scroll()
            .text_size(px(13.))
            .text_color(p.foreground)
            .child(title)
            .child(heading("THIS DELETES"))
            .children(sheet.deletes.iter().map(|it| line(it, &aere_ink::BIN)))
            .child(heading("THIS KEEPS").mt(px(12.)))
            .children(sheet.keeps.iter().map(|it| line(it, &aere_ink::KEPT)))
            .children(warning)
            .children(copies)
            .child(div().flex_none().h(px(22.)))
            .child(self.buttons("Delete project".into(), 32., (90., 120.), 12., cx));
        div()
            .relative()
            .occlude()
            .w(px(440.).min(room.width - px(24.)))
            .child(ink::sheet(p.foreground, p))
            .child(paper)
            .into_any_element()
    }

    fn render_ask(&self, ask: &Ask, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let p = Palette::of(cx);
        let over = div()
            .id("delete-over")
            .role(gpui_kit::Role::Dialog)
            .aria_label(ask.told())
            .absolute()
            .inset_0()
            .occlude()
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &CloseInnermost, window, cx| {
                this.close(window, cx);
            }))
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                if e.keystroke.key == "escape" {
                    this.close(window, cx);
                    cx.stop_propagation();
                }
            }));
        let over = match ask.sheet() {
            // It stays until it is answered.
            Some((sheet, project)) => {
                let shade = gpui_kit::black().opacity(if p.dark { 0.4 } else { 0.2 });
                over.bg(shade)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(self.render_sheet(ask, sheet, project, &p, window, cx))
            }
            // A press elsewhere is a no, and does nothing else.
            None => over
                .on_any_mouse_down(cx.listener(|this, _, window, cx| {
                    this.close(window, cx);
                    cx.stop_propagation();
                }))
                .child(self.render_question(ask, &p, cx)),
        };
        gpui_kit::deferred(over)
            .with_priority(10)
            .into_any_element()
    }

    // -- the line with Undo ------------------------------------------------------

    /// As many lines as there is something to bring back.
    fn follow(&mut self, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let gone = self.store.read(cx).gone();
        let mut has_changed = false;
        for toast in &mut self.toasts {
            let is_there = gone.iter().any(|gone| gone.id() == toast.gone.id());
            if !is_there && toast.leaves.is_none() {
                toast.leaves = Some(now);
                has_changed = true;
            }
        }
        self.had
            .retain(|id| gone.iter().any(|gone| gone.id() == id));
        for gone in gone {
            // (Its line may have made room for newer ones.)
            if self.had.contains(gone.id()) {
                continue;
            }
            self.had.push(gone.id().clone());
            has_changed = true;
            let staying = || self.toasts.iter().filter(|toast| toast.leaves.is_none());
            let row = (0..).find(|row| staying().all(|toast| toast.row != *row));
            self.toasts.push(Toast {
                gone: gone.clone(),
                row: row.unwrap_or_default(),
                since: now,
                leaves: None,
            });
        }
        if has_changed {
            self.tick(cx);
            cx.notify();
        }
    }

    /// Waits until the next number changes, for as long as there is one.
    fn tick(&mut self, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let staying = self.toasts.iter().filter(|toast| toast.leaves.is_none());
        let next = staying.map(|toast| until_next(toast.gone.until, now)).min();
        self.ticks = next.map(|wait| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                _ = this.update(cx, |this, cx| {
                    let now = cx.background_executor().now();
                    this.store
                        .update(cx, |store, cx| store.let_deletions_go(now, cx));
                    this.tick(cx);
                    cx.notify();
                });
            })
        });
    }

    fn undo(&mut self, id: &DeletionId, cx: &mut Context<Self>) {
        self.store.update(cx, |store, cx| store.undo_delete(id, cx));
    }

    fn render_toasts(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let now = cx.background_executor().now();
        let is_still = cx.reduce_motion();
        let is_gone = |toast: &Toast| {
            (toast.leaves).is_some_and(|at| is_still || now.duration_since(at) >= LEAVES)
        };
        self.toasts.retain(|toast| !is_gone(toast));
        if self.toasts.is_empty() {
            return Vec::new();
        }
        let page = self.place.anchor(window);
        // Many at once never cover the page, or go off the top of a small one.
        let most = MOST.min(((f32::from(page.size.height) / ROW) as usize).max(1));
        let staying = self.toasts.iter().filter(|toast| toast.leaves.is_none());
        let mut over = staying.count().saturating_sub(most);
        for toast in &mut self.toasts {
            if over > 0 && toast.leaves.is_none() {
                toast.leaves = Some(now);
                over -= 1;
            }
        }
        let moves = self.toasts.iter().any(|toast| {
            let age = now.duration_since(toast.since);
            toast.leaves.is_some() || age < RISES.max(STRIKE_AFTER + STRIKE)
        });
        if moves && !is_still {
            window.request_animation_frame();
        }
        let can_show = !self.store.read(cx).is_elsewhere();
        let p = Palette::of(cx);
        let toasts = std::mem::take(&mut self.toasts);
        let drawn = (toasts.iter().enumerate())
            .map(|(ix, toast)| {
                let motion = if is_still {
                    Motion::STILL
                } else {
                    Motion::of(toast, now)
                };
                let left = toast.gone.until.saturating_duration_since(now);
                let copies = can_show.then_some(&toast.gone.copies);
                let copies = copies.filter(|copies| !copies.is_empty()).cloned();
                let line = self.render_toast(ix, toast, left, copies, motion, &p, page, cx);
                line.into_any_element()
            })
            .collect();
        self.toasts = toasts;
        drawn
    }

    #[allow(clippy::too_many_arguments)]
    fn render_toast(
        &self,
        ix: usize,
        toast: &Toast,
        left: Duration,
        copies: Option<Vec<PathBuf>>,
        motion: Motion,
        p: &Palette,
        page: Bounds<Pixels>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let line = &toast.gone.line;
        let struck = (!line.struck.is_empty()).then(|| {
            div()
                .relative()
                .min_w_0()
                .child(div().truncate().child(line.struck.clone()))
                .child(ink::strike(motion.struck, p))
        });
        let text = h_flex()
            .min_w_0()
            .flex_initial()
            .child(
                div()
                    .when(struck.is_none(), |d| d.min_w_0().truncate())
                    .child(line.before.clone()),
            )
            .children(struck)
            .when(!line.after.is_empty(), |d| {
                d.child(div().flex_none().child(line.after.clone()))
            });
        let undo = buttons::main(("undo-delete", ix)).on_row();
        let show = buttons::bare(("show-copies", ix)).on_row();
        let card = h_flex().id(("undo-toast", ix));
        #[cfg(all(test, feature = "test-support"))]
        let (undo, show, card) = (
            undo.debug_selector(|| "undo delete".into()),
            show.debug_selector(|| "show copies".into()),
            card.debug_selector(|| "undo toast".into()),
        );
        let id = toast.gone.id().clone();
        let is_leaving = toast.leaves.is_some();
        let widest = (page.size.width - px(40.)).max(px(260.));
        let card = card
            .relative()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .h(px(HEIGHT))
            .max_w(widest)
            .pl(px(16.))
            .pr(px(12.))
            .gap(px(8.))
            .items_center()
            .text_size(px(13.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(p.foreground)
            .child(ink::sheet(p.foreground, p))
            .child(text.pr(px(16.)))
            .children(copies.map(|copies| {
                show.flex_none()
                    .h(px(28.))
                    .label(SHOW_COPIES)
                    .on_click(move |_, _, cx| {
                        // (One of a folder shows them all.)
                        let mut folders = Vec::new();
                        for copy in &copies {
                            if !folders.contains(&copy.parent()) {
                                folders.push(copy.parent());
                                cx.reveal_path(copy);
                            }
                        }
                    })
            }))
            .child(
                undo.cursor_pointer()
                    .flex_none()
                    .h(px(28.))
                    .min_w(px(80.))
                    .label(count(left))
                    // (A reader isn't told each second.)
                    .accessibility_label("Undo")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !is_leaving {
                            this.undo(&id, cx);
                        }
                    })),
            );
        let up = 16. + HEIGHT + SHADE + toast.row as f32 * ROW;
        gpui_kit::deferred(
            div()
                .absolute()
                .left(page.left())
                .w(page.size.width)
                .top(page.bottom() - px(up) + px(motion.down))
                .h(px(HEIGHT + SHADE))
                .flex()
                .justify_center()
                .opacity(motion.shown)
                .child(card),
        )
        .with_priority(8)
    }
}

/// "Undo · 8"
fn count(left: Duration) -> String {
    format!("Undo · {}", left.as_millis().div_ceil(1000))
}

/// Until the number of whole seconds before `until` is another.
fn until_next(until: Instant, now: Instant) -> Duration {
    let left = until.saturating_duration_since(now);
    let over = left.as_millis().saturating_sub(1) % 1000;
    // (A timer may come a little early: one more is past the change for sure.)
    Duration::from_millis(over as u64 + 2)
}

/// How far a line has come.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Motion {
    /// Below its place.
    down: f32,
    shown: f32,
    /// How much of the title is struck through.
    struck: f32,
}

impl Motion {
    const STILL: Self = Self {
        down: 0.,
        shown: 1.,
        struck: 1.,
    };

    /// It springs up from below, then the pen goes through the title; it sinks as it leaves.
    fn of(toast: &Toast, now: Instant) -> Self {
        const FAR: f32 = 18.;
        const DAMPING: f32 = 0.52;
        const SPEED: f32 = 26.;
        let age = now.saturating_duration_since(toast.since);
        let t = age.as_secs_f32();
        let part = |after: Duration, long: Duration| {
            (age.saturating_sub(after).as_secs_f32() / long.as_secs_f32()).min(1.)
        };
        let swing = SPEED * (1. - DAMPING * DAMPING).sqrt();
        let away = if age < RISES {
            let still = DAMPING * SPEED / swing * (swing * t).sin() + (swing * t).cos();
            (-DAMPING * SPEED * t).exp() * still
        } else {
            0.
        };
        let left = toast.leaves.map_or(0., |at| {
            let since = now.saturating_duration_since(at).as_secs_f32();
            (since / LEAVES.as_secs_f32()).min(1.)
        });
        Self {
            down: FAR * away + 8. * left,
            shown: part(Duration::ZERO, Duration::from_millis(70)) * (1. - left),
            struck: part(STRIKE_AFTER, STRIKE),
        }
    }
}

#[cfg(all(test, feature = "test-support"))]
impl DeletingView {
    /// The question that is up, or what the sheet says.
    pub(super) fn asks(&self) -> Option<String> {
        let ask = self.ask.as_ref()?;
        Some(match ask.sheet() {
            Some((sheet, _)) => format!("{sheet:?}"),
            None => words::question(&ask.going),
        })
    }

    /// The lines with Undo that stay, from the foot up, each with its button.
    pub(super) fn says(&self, now: Instant) -> Vec<String> {
        let staying = self.toasts.iter().filter(|toast| toast.leaves.is_none());
        let mut staying: Vec<_> = staying.collect();
        staying.sort_by_key(|toast| toast.row);
        let say = |toast: &&Toast| {
            let line = &toast.gone.line;
            let left = toast.gone.until.saturating_duration_since(now);
            let (before, struck, after) = (&line.before, &line.struck, &line.after);
            format!("{before}{struck}{after} [{}]", count(left))
        };
        staying.iter().map(say).collect()
    }
}

impl Render for DeletingView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut over = self.render_toasts(window, cx);
        if let Some(ask) = &self.ask {
            over.push(self.render_ask(ask, window, cx));
        }
        if crate::reader::is_on(window) {
            let asked = self.ask.as_ref().map(Ask::told).unwrap_or_default();
            let gone = self.toasts.iter().rfind(|toast| toast.leaves.is_none());
            let gone = gone.map(|toast| {
                let line = &toast.gone.line;
                format!("{}{}{}", line.before, line.struck, line.after)
            });
            over.extend([
                crate::reader::tells("asked", asked, true).into_any_element(),
                crate::reader::tells("gone", gone.unwrap_or_default(), false).into_any_element(),
            ]);
        }
        over.extend(crate::reader::noted(window).map(|noted| noted.into_any_element()));
        div().absolute().inset_0().children(over)
    }
}

impl WorkspaceView {
    /// The chat `from` went and `to` is there again: what was put into its message box meanwhile goes on in that one.
    pub(super) fn take_typed(
        &mut self,
        from: &ThreadId,
        to: &ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        fn join<T>(map: &mut super::HashMap<ThreadId, Vec<T>>, from: &ThreadId, to: &ThreadId) {
            if let Some(more) = map.remove(from) {
                map.entry(to.clone()).or_default().extend(more);
            }
        }
        join(&mut self.pasted, from, to);
        join(&mut self.page_notes, from, to);
        join(&mut self.doc_notes, from, to);
        join(&mut self.diff_notes, from, to);
        if let Some(images) = self.attachments.remove(from) {
            self.add_images(to, images, cx);
        }
        self.typed.remove(from);
        self.draft_saves.remove(from);
        self.observed.remove(from);
        self.composer_subs.remove(from);
        let old = self.composers.remove(from);
        let had_keys =
            (old.as_ref()).is_some_and(|old| old.read(cx).focus_handle(cx).is_focused(window));
        let has_keys = had_keys && self.store.read(cx).selected.as_ref() == Some(to);
        let typed = old.map(|old| old.read(cx).value().to_string());
        let mut typed = typed.filter(|typed| !typed.trim().is_empty());
        // What was left in the old one before, which this window hasn't shown yet.
        let store = self.store.read(cx);
        let draft = (store.workspace.thread(to)).and_then(|t| Some(t.draft_text()?.to_owned()));
        if let Some(typed) = &mut typed
            && self.drafts_restored.insert(to.clone())
            && let Some(draft) = draft
        {
            *typed = format!("{}\n\n{typed}", draft.trim_end());
        }
        if let Some(d) = self.dictation.as_mut().filter(|d| d.thread_id == *from) {
            d.thread_id = to.clone();
        }
        self.went.remove(to);
        self.went.insert(from.clone(), to.clone());
        self.goes_on_in_composer(to, typed, has_keys, window, cx);
    }
}

#[cfg(all(test, feature = "test-support"))]
impl WorkspaceView {
    pub(crate) fn asks_to_delete(&self, cx: &App) -> Option<String> {
        self.deleting.as_ref().and_then(|d| d.read(cx).asks())
    }

    pub(crate) fn types(
        &mut self,
        id: &ThreadId,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let typed = Some(text.to_owned());
        self.goes_on_in_composer(id, typed, false, window, cx);
    }

    pub(crate) fn typed_in(&self, id: &ThreadId, cx: &App) -> String {
        let composer = self.composers.get(id);
        composer.map_or_else(String::new, |c| c.read(cx).value().to_string())
    }

    pub(crate) fn focuses(&self, id: &ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        self.composers[id].update(cx, |composer, cx| composer.focus(window, cx));
    }

    pub(crate) fn has_keys_in(&self, id: &ThreadId, window: &Window, cx: &App) -> bool {
        let composer = self.composers.get(id);
        composer.is_some_and(|c| c.read(cx).focus_handle(cx).is_focused(window))
    }

    pub(crate) fn picks(&mut self, ids: Vec<ThreadId>) {
        self.multi = ids;
    }

    pub(crate) fn picked(&self) -> usize {
        self.multi.len()
    }

    pub(crate) fn says_deleted(&self, cx: &App) -> Vec<String> {
        let now = cx.background_executor().now();
        self.deleting
            .as_ref()
            .map_or_else(Vec::new, |d| d.read(cx).says(now))
    }
}

/// "Delete Chat", with "…" where the person will be asked.
pub(crate) fn title(thread: &loft_protocol::Thread) -> String {
    let what = if thread.role.is_some() {
        "Thread"
    } else {
        "Chat"
    };
    let more = if asks_before(thread) { "…" } else { "" };
    format!("Delete {what}{more}")
}

/// Asks to delete these chats and threads.
pub(crate) fn delete_threads(store: &Entity<AppStore>, ids: Vec<ThreadId>, cx: &mut App) {
    let what = |thread_id| Doomed::Thread { thread_id };
    delete(store, ids.into_iter().map(what).collect(), cx);
}

/// Asks first where Undo wouldn't bring everything back.
pub(crate) fn delete(store: &Entity<AppStore>, what: Vec<Doomed>, cx: &mut App) {
    store.update(cx, |store, cx| store.delete(what, cx));
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{point, size};

    fn at(x: f32, y: f32, width: f32, height: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(width), px(height)))
    }

    #[test]
    fn the_line_stands_over_the_box_it_would_cover() {
        let window = at(0., 0., 1200., 800.);
        let page = at(250., 50., 950., 750.);
        let anchor = |boxes: &[Bounds<Pixels>]| {
            let drawn = Drawn {
                page: Some(page),
                boxes: boxes.to_vec(),
            };
            f32::from(drawn.anchor(window).bottom())
        };
        assert_eq!(anchor(&[]), 800.);
        // 10 over it, with the 16 that the line keeps from its foot.
        assert_eq!(anchor(&[at(300., 700., 800., 90.)]), 706.);
        // One high up, as in a new chat, isn't in the way.
        assert_eq!(anchor(&[at(300., 300., 800., 90.)]), 800.);
        // Over that one it is in the way of the next.
        let two = [at(300., 620., 800., 60.), at(300., 700., 800., 90.)];
        assert_eq!(anchor(&two), 626.);
        // There is no room over a box that fills the page.
        assert_eq!(anchor(&[at(300., 60., 800., 730.)]), 800.);
        assert_eq!(Drawn::default().anchor(window), window);
    }

    #[test]
    fn it_is_drawn_again_only_when_the_number_changes() {
        let now = Instant::now();
        let ms = Duration::from_millis;
        for left in [8_000, 7_999, 7_001, 7_000, 1_000, 999, 2, 1] {
            let until = now + ms(left);
            let wait = until_next(until, now);
            let left = |after| count(until.saturating_duration_since(now + after));
            assert_ne!(left(wait), left(ms(0)), "{until:?}");
            assert_eq!(left(wait - ms(2)), left(ms(0)), "{until:?}");
        }
        assert_eq!(count(ms(8_000)), "Undo · 8");
        assert_eq!(count(ms(1)), "Undo · 1");
    }
}
