// Changed for Aere Agents: new here.
//! Cue on the screen: the view over a chat that he is drawn in. What he does is in `aere-cue`; this passes on the time, the place, the pointer
//! and what the agent does, and puts his picture where he is.
//!
//! Nothing runs while he stands still. While he moves the window is drawn sixty times a second, for the second or two that takes; while an
//! agent works he goes along with what is looping anyway (`spinner.rs`).

#[path = "cue_cache.rs"]
mod cache;

use crate::theme::Palette;
use aere_cue::{Doing, Ended, Face, Inks, Job, News, Perch, Picture, Point, Seat, State, at};
#[cfg(all(test, feature = "test-support"))]
pub(crate) use cache::FrameCache;
pub(crate) use cache::{DetachGuard, PeekCache, picture_of};
use cache::{FrameKey, LoopCache, LoopScope, SeenKey};
use gpui_kit::{
    App, Bounds, Context, CursorStyle, DispatchPhase, ElementId, Hitbox, HitboxBehavior, Hsla,
    IntoElement, MouseButton, MouseDownEvent, MouseExitEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    Render, RenderImage, Rgba, Styled as _, Subscription, Task, Window, canvas, point, px, size,
};
use loft_client::model::ThreadModel;
use loft_protocol::{
    DecisionKind, Item, ItemBody, ItemStatus, RequestStatus, ToolKind, TurnStatus,
};
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use web_time::{Duration, Instant};

/// Of the icon's size: in a chat, and in one that hasn't begun, where he stands in the middle.
const SCALE: f32 = 0.6;
const NEW_SCALE: f32 = 1.12;
/// From the left end of his edge to the middle of him.
const FROM_LEFT: f32 = 54.;
/// What a new chat keeps free for him between its words and its box, and with how little of it he does.
pub(crate) const NEW_ROOM: f32 = 87.;
const NEW_LEAST: f32 = 65.;
/// From the end of what comes above to the pen line he looks over.
const BELOW: f32 = 5.;
/// The room a chat keeps free for him under its last line.
pub(crate) const ROOM: f32 = 52.;
/// Between two pictures: while grabbed/thrown (60 Hz), during pointer hover/touch (30 Hz),
/// during autonomous motion (12 Hz), and while an agent works (~10.5 Hz).
const INTERACTIVE_FRAME: f64 = 0.016;
pub(crate) const FRAME: f64 = 1. / 30.;
pub(crate) const AMBIENT_FRAME: f64 = 1. / 12.;
pub(crate) const LOOP: f64 = 0.095;
/// With less motion a pose stands for a moment; so often he is asked whether it is over.
pub(crate) const STILL: f64 = 0.2;
/// With less motion a pose fades into the next in this time (seconds).
pub(crate) const FADES: f64 = 0.17;

/// He looks round and waves in the first new chat after a start.
static SAID_HELLO: AtomicBool = AtomicBool::new(false);

/// The edge he looks over, on the window: put in place by [`CueView::edge`].
type Edge = Rc<Cell<Option<Bounds<Pixels>>>>;

pub(crate) struct CueView {
    perch: Perch,
    edge: Edge,
    /// What is free over it in a chat that hasn't begun.
    over: Edge,
    is_new: bool,
    /// He has a place in the chat shown, and words of it are where he would be.
    stands: bool,
    aside: bool,
    colors: [Hsla; 3],
    began: Instant,
    /// When he was stepped last (his clock had stopped before that if he stood still).
    stepped: f64,
    ran: bool,
    drawn: Option<Drawn>,
    old: Option<(Picture, f64)>,
    cache: LoopCache,
    mount_gen: u64,
    /// The next time he is to be drawn, if nothing else draws him.
    wake: Option<(f64, Task<()>)>,
    was_near: bool,
    _activation: Subscription,
}

struct Drawn {
    at: f64,
    inks: Inks,
    seat: Seat,
    status: (Job, Face, bool),
    reduced: bool,
    origin: (i32, i32),
    /// `Some(key)` when `image` is owned by `LoopCache` (dropped on cache eviction/clear).
    cached: Option<FrameKey>,
    picture: Option<Picture>,
    image: Option<Arc<RenderImage>>,
}

impl Drawn {
    /// Returns the displayed pose as a `Picture`, reconstructing from the cached
    /// `RenderImage` when `picture` was omitted so Reduce Motion crossfades cleanly.
    fn snapshot(&self) -> Option<Picture> {
        self.picture.clone().or_else(|| {
            self.image
                .as_deref()
                .and_then(|img| picture_of(self.origin, img))
        })
    }
}

fn drop_uncached(was: Option<Drawn>, window: Option<&mut Window>, cx: &mut App) {
    if let Some(old) = was.filter(|w| w.cached.is_none()).and_then(|w| w.image) {
        cx.drop_image(old, window);
    }
}

/// Where he stands on an edge this wide.
fn middle(width: f32, is_new: bool) -> f32 {
    match is_new {
        true => width / 2.,
        false => FROM_LEFT.min(width),
    }
}

fn rgb(color: Hsla) -> [f32; 3] {
    let Rgba { r, g, b, .. } = color.into();
    [r, g, b]
}

/// The colours he is drawn in on this window.
pub(crate) fn inks(p: &Palette, paper: Hsla, window: &Window) -> Inks {
    Inks {
        ink: rgb(p.foreground),
        paper: rgb(paper),
        red: rgb(p.red),
        pixels: window.scale_factor(),
    }
}

pub(crate) fn image_of(picture: &Picture) -> Option<Arc<RenderImage>> {
    // (Blue first: what GPUI takes, whatever the type is called.)
    let (width, height) = (picture.width, picture.height);
    let pixels = image::RgbaImage::from_raw(width, height, picture.bgra.clone())?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(pixels)])))
}

impl CueView {
    pub(crate) fn new(p: &Palette, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.on_release(|this, cx| this.clear_cache(None, cx))
            .detach();
        let activation = cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                cx.notify();
            } else {
                this.wake = None;
                this.ran = false;
            }
        });
        CueView {
            perch: Perch::new(SAID_HELLO.load(Ordering::Relaxed)),
            edge: Edge::default(),
            over: Edge::default(),
            is_new: false,
            stands: false,
            aside: false,
            colors: [p.foreground, p.background, p.red],
            began: cx.background_executor().now(),
            stepped: 0.,
            ran: false,
            drawn: None,
            old: None,
            cache: LoopCache::default(),
            mount_gen: 0,
            wake: None,
            was_near: false,
            _activation: activation,
        }
    }

    /// (By GPUI's clock, which a test can put forward.)
    fn now(&self, cx: &App) -> f64 {
        let now = cx.background_executor().now();
        now.duration_since(self.began).as_secs_f64()
    }

    /// Where his middle is, just over the edge, on the window; what he does; how he looks.
    #[cfg(all(test, feature = "test-support"))]
    pub(crate) fn seen(&self) -> (gpui_kit::Point<Pixels>, State, Option<Picture>) {
        let edge = self.edge.get().unwrap();
        let along = middle(f32::from(edge.size.width), self.is_new);
        let on = edge.origin + point(px(along), px(BELOW - 8.));
        let picture = self.drawn.as_ref().and_then(Drawn::snapshot);
        (on, self.perch.play.state(), picture)
    }

    /// Where he was drawn last, and how large.
    #[cfg(all(test, feature = "test-support"))]
    pub(crate) fn seat(&self) -> Option<Seat> {
        self.drawn.as_ref().map(|drawn| drawn.seat)
    }

    /// Goes where he looks over the upper edge of what comes next, as wide as that.
    pub(crate) fn edge(&self) -> impl IntoElement + use<> {
        let edge = self.edge.clone();
        canvas(move |bounds, _, _| edge.set(Some(bounds)), |_, _, _, _| {})
            .w_full()
            .h_0()
    }

    /// The room for him under the words of a new chat. It gives way where there is little.
    pub(crate) fn room_in_new(&self) -> impl IntoElement + use<> {
        let over = self.over.clone();
        canvas(move |bounds, _, _| over.set(Some(bounds)), |_, _, _, _| {})
            .w_full()
            .h(px(NEW_ROOM))
            .min_h(px(8.))
    }

    /// What goes on in the chat he is in, before he is drawn. `stands`: there is room for him. `aside`: words are where he would be.
    pub(crate) fn tell(&mut self, news: &News, stands: bool, aside: bool, p: &Palette, cx: &App) {
        self.colors = [p.foreground, p.background, p.red];
        (self.stands, self.aside) = (stands, aside);
        self.is_new = news.is_new;
        self.edge.set(None);
        self.over.set(None);
        let now = self.now(cx);
        self.perch.tell(news, now);
        // At the words, as they come. (With less motion his eyes follow nothing.)
        let caret = (news.typed > 0 && !self.perch.play.is_reduced())
            .then(|| self.perch.play.seat())
            .flatten()
            .map(|seat| {
                let wide = (seat.right - seat.left - 40.).max(1.);
                at(
                    seat.left + 20. + (news.typed as f32 * 7.4) % wide,
                    seat.edge + 26.,
                )
            });
        self.perch.caret(caret);
    }

    /// A message went off.
    pub(crate) fn sent(&mut self, cx: &mut Context<Self>) {
        self.perch.sent(self.now(cx));
        cx.notify();
    }

    /// Files were dropped on the chat.
    pub(crate) fn swallowed(&mut self, cx: &mut Context<Self>) {
        self.perch.swallowed(self.now(cx));
        cx.notify();
    }

    /// Cancels any armed wake timer on handoff so no onboarding wake lingers.
    pub(crate) fn clear_wake(&mut self) {
        self.wake = None;
    }

    /// Whether a wake timer is currently armed (tests only).
    #[cfg(all(test, feature = "test-support"))]
    pub(crate) fn has_wake(&self) -> bool {
        self.wake.is_some()
    }

    /// His place, his clock and his picture, for this frame. Where he can be pressed.
    fn prepare(
        &mut self,
        field: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let now = self.now(cx);
        let of = |v: Pixels| f32::from(v);
        let seat = self
            .edge
            .get()
            .filter(|_| self.stands)
            .filter(|_| match self.is_new {
                true => (self.over.get()).is_none_or(|over| of(over.size.height) >= NEW_LEAST),
                false => true,
            })
            .map(|edge| {
                let left = of(edge.left() - field.left());
                let right = of(edge.right() - field.left());
                Seat {
                    x: left + middle(right - left, self.is_new),
                    edge: of(edge.top() - field.top()) + BELOW,
                    left,
                    right,
                    scale: if self.is_new { NEW_SCALE } else { SCALE },
                    top: 0.,
                    field: (0., of(field.size.width)),
                }
            })
            // (All of him has to fit over it.)
            .filter(|seat| seat.edge > 110. && seat.right - seat.left > 200.);
        let active = window.is_window_active();
        let less = cx.reduce_motion();
        self.perch.play.reduce(less);
        self.perch.sit_at(seat, self.aside, now);
        if self.perch.said_hello() {
            SAID_HELLO.store(true, Ordering::Relaxed);
        }
        let due = active && self.perch.next().is_some_and(|due| now >= due);
        let (moves, loops) = (self.perch.moves(), self.perch.loops());
        if active && (moves || loops || due) {
            let ran = std::mem::replace(&mut self.ran, true);
            // (After a rest, or a hitch, he goes on from where he was.)
            let seconds = if ran { now - self.stepped } else { 1. / 60. };
            // (Nothing jumps with less motion: there he is asked rarely.)
            let most = match less {
                true => STILL,
                false if moves => 0.1,
                false => 1.2 * LOOP,
            };
            self.perch.step(seconds.clamp(0.001, most) as f32, now);
            self.stepped = now;
        } else {
            self.ran = false;
        }

        let inks = Inks {
            ink: rgb(self.colors[0]),
            paper: rgb(self.colors[1]),
            red: rgb(self.colors[2]),
            pixels: window.scale_factor(),
        };
        if !active && self.perch.has_pending_job() {
            self.perch.snap_static(now);
        }
        let status = (self.perch.job(), *self.perch.play.face(), self.aside);
        // Static status/geometry/palette/motion-mode changes still update while inactive;
        // ambient animation stepping and loop ticks only advance while active.
        let static_stale = self.drawn.as_ref().is_none_or(|drawn| {
            Some(drawn.seat) != seat
                || drawn.inks != inks
                || drawn.status != status
                || drawn.reduced != less
        });
        let anim_stale = active
            && (less
                || self.old.is_some()
                || self.drawn.as_ref().is_none_or(|drawn| {
                    moves || due || self.perch.moves() || (loops && now - drawn.at >= LOOP)
                }));
        if static_stale || anim_stale {
            if !active && static_stale {
                self.perch.snap_static(now);
            }
            self.draw(seat, inks, now, window, cx);
        } else if active && (!loops || less) && !self.cache.is_empty() {
            if self.drawn.as_ref().is_some_and(|d| d.cached.is_some()) {
                self.draw(seat, inks, now, window, cx);
            } else {
                self.cache.clear(Some(window), cx);
            }
        }
        self.plan(now, window, cx);
        let [left, top, right, bottom] = self.perch.play.reach().filter(|_| !self.aside)?;
        Some(Bounds::from_corners(
            field.origin + point(px(left), px(top)),
            field.origin + point(px(right), px(bottom)),
        ))
    }

    fn loop_frame(&self, seat: Seat, inks: Inks, now: f64) -> (LoopScope, FrameKey) {
        let foot = self.perch.play.foot();
        let job = self.perch.job();
        let scope = LoopScope {
            job,
            seat,
            inks,
            foot_x_bits: foot.x.to_bits(),
            foot_y_bits: foot.y.to_bits(),
        };
        let mates = matches!(job, Job::Work { many: true, .. }).then(|| {
            [
                SeenKey::of(self.perch.seen(now, 1)),
                SeenKey::of(self.perch.seen(now, 2)),
            ]
        });
        let key = FrameKey {
            main: SeenKey::of(self.perch.seen(now, 0)),
            mates,
        };
        (scope, key)
    }

    fn on_detach(&mut self, mount_gen: u64, cx: &mut Context<Self>) {
        if self.mount_gen == mount_gen {
            self.clear_cache(None, cx);
        }
    }

    /// Drops cached loop textures and the active frame when Cue leaves the tree.
    pub(crate) fn clear_cache(&mut self, mut window: Option<&mut Window>, cx: &mut App) {
        drop_uncached(self.drawn.take(), window.as_deref_mut(), cx);
        self.cache.clear(window, cx);
        self.wake = None;
    }

    fn draw(
        &mut self,
        seat: Option<Seat>,
        inks: Inks,
        now: f64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let less = cx.reduce_motion();
        let status = (self.perch.job(), *self.perch.play.face(), self.aside);
        if let Some(seat) = seat
            .filter(|_| !less && self.old.is_none() && self.perch.loops() && !self.perch.moves())
        {
            let (scope, key) = self.loop_frame(seat, inks, now);
            if let Some(was) = &mut self.drawn
                && was.seat == seat
                && was.inks == inks
                && was.status == status
                && was.reduced == less
                && was.cached == Some(key)
                && self.cache.scope == Some(scope)
            {
                was.at = now;
                return;
            }
            drop_uncached(self.drawn.take(), Some(window), cx);
            let perch = &self.perch;
            let (origin, image) = self
                .cache
                .get_or_insert(scope, key, window, cx, || aere_cue::draw(perch, &inks, now));
            self.drawn = Some(Drawn {
                at: now,
                inks,
                seat,
                status,
                reduced: less,
                origin,
                cached: Some(key),
                picture: None,
                image,
            });
            return;
        }

        let picture = seat.and_then(|_| aere_cue::draw(&self.perch, &inks, now));
        if let Some(was) = &mut self.drawn
            && was.cached.is_none()
            && (Some(was.seat), &was.picture) == (seat, &picture)
            && self.old.is_none()
        {
            // He is on the screen already.
            (was.at, was.inks, was.status, was.reduced) = (now, inks, status, less);
            if !self.perch.loops() || less {
                self.cache.clear(Some(window), cx);
            }
            return;
        }
        let was = self.drawn.take();
        let mut shown = None;
        if less && window.is_window_active() {
            let prev = was
                .as_ref()
                .filter(|old| Some(old.seat) == seat)
                .and_then(Drawn::snapshot);
            if prev != picture
                && let Some(old) = prev
            {
                self.old = Some((old, now));
            }
            self.old.take_if(|(_, since)| now - *since >= FADES);
            if let (Some((old, since)), Some(new)) = (&self.old, &picture) {
                shown = Some(new.fading_from(old, ((now - since) / FADES) as f32));
            }
        } else {
            self.old = None;
        }
        let origin = picture.as_ref().map_or((0, 0), |p| (p.x, p.y));
        let image = shown.as_ref().or(picture.as_ref()).and_then(image_of);
        drop_uncached(was, Some(window), cx);
        if !self.perch.loops() || less {
            self.cache.clear(Some(window), cx);
        }
        self.drawn = seat.map(|seat| Drawn {
            at: now,
            inks,
            seat,
            status,
            reduced: less,
            origin,
            cached: None,
            picture,
            image,
        });
    }

    /// Next wake interval (seconds) while the window is active, or `None` when still.
    fn wake_interval(&self, now: f64, reduce_motion: bool) -> Option<f64> {
        if self.perch.moves() || self.old.is_some() {
            let poses = reduce_motion && self.old.is_none();
            let grabbed = matches!(
                self.perch.play.state(),
                State::Pressed | State::Held | State::Flies | State::Sails
            );
            let touched =
                self.was_near || self.perch.play.act().is_some_and(aere_cue::Act::is_touch);
            Some(if poses {
                STILL
            } else if grabbed {
                INTERACTIVE_FRAME
            } else if touched || self.old.is_some() {
                FRAME
            } else {
                AMBIENT_FRAME
            })
        } else {
            // (What loops has its own clock: see `render`.)
            self.perch.next().map(|due| (due - now).max(0.001))
        }
    }

    /// Has him drawn again when he moves on or does something by himself.
    fn plan(&mut self, now: f64, window: &Window, cx: &mut Context<Self>) {
        if !window.is_window_active() {
            self.wake = None;
            return;
        }
        let Some(wait) = self.wake_interval(now, cx.reduce_motion()) else {
            self.wake = None;
            return;
        };
        let due = now + wait;
        if self
            .wake
            .as_ref()
            .is_some_and(|(at, _)| *at <= due && *at > now)
        {
            return;
        }
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_secs_f64(wait))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.wake = None;
                cx.notify();
            });
        });
        self.wake = Some((due, task));
    }

    fn paint(&self, field: Bounds<Pixels>, window: &mut Window) {
        let Some(drawn) = &self.drawn else { return };
        let Some(image) = &drawn.image else { return };
        let pixels = drawn.inks.pixels;
        // (Fading, it is as large as both poses.)
        let own = image.size(0);
        let (mut x, mut y) = drawn.origin;
        if let Some((old, _)) = &self.old {
            (x, y) = (x.min(old.x), y.min(old.y));
        }
        let on = |v: f32| px(v / pixels);
        let bounds = Bounds::new(
            field.origin + point(on(x as f32), on(y as f32)),
            size(on(own.width.0 as f32), on(own.height.0 as f32)),
        );
        let square = Default::default();
        if let Err(err) = window.paint_image(bounds, bounds, square, image.clone(), 0, false) {
            tracing::warn!("Cue: {err:#}");
        }
    }

    // The pointer.

    fn down(&mut self, to: Point, cx: &mut Context<Self>) -> bool {
        if !self.perch.takes(to) {
            return false;
        }
        self.perch.down(to, self.now(cx));
        cx.notify();
        true
    }

    fn is_pressed(&self) -> bool {
        matches!(self.perch.play.state(), State::Pressed | State::Held)
    }

    /// `free`: nothing lies between him and the pointer, if it is on him.
    fn moved(&mut self, to: Point, pressed: bool, free: bool, cx: &mut Context<Self>) {
        let now = self.now(cx);
        if self.is_pressed() {
            // (The end of a press can get lost outside the window.)
            if pressed {
                self.perch.moved(to);
            } else {
                self.perch.up(now);
            }
            return cx.notify();
        }
        let free = free || !self.perch.takes(to);
        let near = free && !pressed && !cx.reduce_motion() && self.perch.is_near(to);
        if near || self.was_near {
            self.perch.pointer(near.then_some(to), now);
            self.was_near = near;
            if self.perch.moves() {
                cx.notify();
            }
        }
    }

    fn up(&mut self, cx: &mut Context<Self>) {
        if self.is_pressed() {
            self.perch.up(self.now(cx));
            cx.notify();
        }
    }

    /// Passes on the pointer while this frame is on the screen.
    fn listen(
        this: &gpui_kit::Entity<Self>,
        on: Option<Hitbox>,
        origin: gpui_kit::Point<Pixels>,
        window: &mut Window,
    ) {
        let to = move |p: gpui_kit::Point<Pixels>| {
            at(f32::from(p.x - origin.x), f32::from(p.y - origin.y))
        };
        let hovered = on.clone();
        if let Some(on) = on {
            let this = this.clone();
            // (Bubbling, so that an open menu has seen a press beside it.)
            window.on_mouse_event(move |e: &MouseDownEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble
                    && e.button == MouseButton::Left
                    && on.is_hovered(window)
                    && this.update(cx, |this, cx| this.down(to(e.position), cx))
                {
                    // The press is his: no text is selected, and the box keeps the keyboard.
                    gpui_kit::component::GlobalState::suppress_text_selection(cx);
                    window.prevent_default();
                    cx.stop_propagation();
                }
            });
        }
        let view = this.clone();
        window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
            if phase == DispatchPhase::Capture {
                let pressed = e.pressed_button == Some(MouseButton::Left);
                let free = hovered.as_ref().is_some_and(|on| on.is_hovered(window));
                view.update(cx, |this, cx| this.moved(to(e.position), pressed, free, cx));
            }
        });
        let view = this.clone();
        window.on_mouse_event(move |_: &MouseExitEvent, phase, _, cx| {
            if phase == DispatchPhase::Capture {
                view.update(cx, |this, cx| {
                    if !this.is_pressed() {
                        this.perch.pointer(None, this.now(cx));
                        cx.notify();
                    }
                });
            }
        });
        let view = this.clone();
        window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
            if phase == DispatchPhase::Capture && e.button == MouseButton::Left {
                view.update(cx, |this, cx| this.up(cx));
            }
        });
    }
}

impl Render for CueView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.perch.loops() && window.is_window_active() {
            crate::spinner::keep_drawing(false, window, cx);
        }
        let (weak, async_cx) = (cx.weak_entity(), cx.to_async());
        window.with_global_id(ElementId::Name("cue-live".into()), |id, window| {
            window.with_element_state(id, |state: Option<DetachGuard>, _| {
                let guard = state.unwrap_or_else(|| {
                    self.mount_gen = self.mount_gen.wrapping_add(1);
                    let mount_gen = self.mount_gen;
                    DetachGuard::new(async_cx, move |cx| {
                        let _ = weak.update(cx, |cue, cx| cue.on_detach(mount_gen, cx));
                    })
                });
                ((), guard)
            });
        });
        let (before, after) = (cx.entity(), cx.entity());
        canvas(
            move |field, window, cx| {
                let reach = before.update(cx, |this, cx| this.prepare(field, window, cx));
                reach.map(|on| window.insert_hitbox(on, HitboxBehavior::BlockMouseExceptScroll))
            },
            move |field, on, window, cx: &mut App| {
                let this = after.read(cx);
                this.paint(field, window);
                if this.perch.play.state() == State::Held {
                    window.set_window_cursor_style(CursorStyle::ClosedHand);
                }
                Self::listen(&after, on, field.origin, window);
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }
}

// What goes on in a chat, for him.

/// At most so many of a turn's last items are looked at.
const LOOKED_AT: usize = 64;

fn doing(items: &[Item]) -> (Doing, bool) {
    let under_way = |item: &&Item| item.status == ItemStatus::InProgress;
    let (mut doing, mut tools) = (None, 0);
    for item in items.iter().rev().take(LOOKED_AT).filter(under_way) {
        let one = match &item.body {
            ItemBody::ToolCall { tool_kind, .. } => {
                tools += 1;
                match tool_kind {
                    ToolKind::FileChange => Doing::Write,
                    ToolKind::FileRead | ToolKind::Search | ToolKind::WebFetch => Doing::Read,
                    _ => Doing::Other,
                }
            }
            ItemBody::AssistantMessage { .. } => Doing::Write,
            ItemBody::Reasoning { .. } => Doing::Think,
            _ => Doing::Other,
        };
        doing.get_or_insert(one);
    }
    // (Between two steps it thinks.)
    (doing.unwrap_or(Doing::Think), tools > 1)
}

/// `there`: the engine the chat is on can be reached.
pub(crate) fn news(
    model: &ThreadModel,
    is_new: bool,
    there: bool,
    typed: usize,
    now_ms: i64,
) -> News {
    let running = model.running_turn().is_some();
    let last = model.last_turn().filter(|turn| turn.status.is_terminal());
    let spent = |limit: loft_protocol::LimitStop| limit.resets_at_ms.is_none_or(|at| at > now_ms);
    let failed = last.is_some_and(|turn| turn.status == TurnStatus::Failed);
    let job = if !there {
        Job::Away
    } else if (model.open_requests()).any(|r| !running || !r.is_held()) {
        Job::Ask
    } else if running {
        let (doing, many) = doing(&model.items);
        Job::Work { doing, many }
    } else if model.thread.limit.is_some_and(spent) {
        Job::Spent
    } else if failed && model.thread.limit.is_none() {
        Job::Stuck
    } else {
        Job::Rest
    };
    let ended = last.map(|turn| {
        let how = match turn.status {
            TurnStatus::Interrupted => Ended::Stopped,
            TurnStatus::Failed => Ended::Badly,
            _ => Ended::Well,
        };
        let took =
            (turn.ended_at_ms.unwrap_or(turn.started_at_ms)).saturating_sub(turn.started_at_ms);
        (turn.id.to_string(), how, took as f32 / 1000.)
    });
    let answered = |request: &&loft_protocol::RuntimeRequest| {
        request.status == RequestStatus::Resolved && request.decision.is_some()
    };
    let answer = model.requests.iter().rev().find(answered).map(|request| {
        let no = [Some(DecisionKind::Deny), Some(DecisionKind::DenyAndStop)];
        (request.id.to_string(), !no.contains(&request.decision))
    });
    News {
        chat: model.thread.id.to_string(),
        is_new,
        job,
        ended,
        below: false,
        answer,
        typed,
    }
}

#[cfg(test)]
#[path = "cue_tests.rs"]
mod tests;
