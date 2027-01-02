// Changed for Aere Agents: new here.
//! Cue at the foot of the sidebar: what all agents together do, and a press goes to the one that waits for you, else to a new chat. How he
//! moves is in `aere-cue` (`Peek`); this tells him what goes on, and passes on the pointer and the time.
//!
//! Nothing runs while he stands still. While an agent works he goes along with what loops anyway (`spinner.rs`).

use super::side_lists::needs_the_person;
use super::*;
use crate::cue::{
    AMBIENT_FRAME, DetachGuard, FADES, FRAME, LOOP, PeekCache, STILL, image_of, inks, picture_of,
};
use aere_cue::{Agents, Inks, Peek, Picture, at};
use gpui_kit::{Bounds, MouseButton, Pixels, RenderImage, Task, WeakEntity, canvas, point, size};
use loft_protocol::TurnStatus;
use std::collections::HashSet;
use std::sync::Arc;
use web_time::{Duration, Instant};

/// Quantized steps across one `Peek::PEN` cycle (3.9 s / 40 = 97.5 ms/frame),
/// matching both the ~10 Hz spinner cadence and `PeekCache` capacity so
/// steady-state working loops stay 100% cached after one cycle with zero thrash.
const PEEK_LOOP_STEPS: usize = 40;

fn peek_loop_key(now: f64) -> (u8, f64) {
    let phase = (now / Peek::PEN).rem_euclid(1.0);
    let step = ((phase * PEEK_LOOP_STEPS as f64).floor() as usize).min(PEEK_LOOP_STEPS - 1);
    let sample_now = (step as f64 / PEEK_LOOP_STEPS as f64) * Peek::PEN;
    (step as u8, sample_now)
}

pub(crate) struct CueButton {
    store: Entity<AppStore>,
    view: WeakEntity<WorkspaceView>,
    peek: Peek,
    /// How many things wait for the person.
    waiting: usize,
    /// The threads that were at work when he was told last.
    at_work: HashSet<ThreadId>,
    /// One of them came to a good end then: he hasn't shown it yet.
    finished: Option<f64>,
    began: Instant,
    /// When he was stepped last (his clock had stopped before that if he stood still).
    stepped: f64,
    ran: bool,
    drawn: Option<Drawn>,
    old: Option<(Picture, f64)>,
    cache: PeekCache,
    mount_gen: u64,
    /// The next time he is to be drawn, if nothing else draws him.
    wake: Option<(f64, Task<()>)>,
    /// State changed since the last rasterization (e.g. snapped pose under Reduce Motion).
    dirty: bool,
    _told: Subscription,
    _activation: Subscription,
}

fn is_at_work(thread: &loft_protocol::Thread) -> bool {
    thread.status == ThreadStatus::Running || thread.is_waiting()
}

struct Drawn {
    at: f64,
    inks: Inks,
    reduced: bool,
    origin: (i32, i32),
    /// `Some(key)` when `image` is owned by `PeekCache` (dropped on cache eviction/clear).
    cached: Option<u8>,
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

impl CueButton {
    pub(super) fn new(
        store: Entity<AppStore>,
        view: WeakEntity<WorkspaceView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.on_release(|this, cx| this.clear_cache(None, cx))
            .detach();
        let told = cx.observe(&store, |this, _, cx| this.look(cx));
        let activation = cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                cx.notify();
            } else {
                this.wake = None;
                this.ran = false;
            }
        });
        let mut this = CueButton {
            store,
            view,
            peek: Peek::default(),
            waiting: 0,
            at_work: HashSet::new(),
            finished: None,
            began: cx.background_executor().now(),
            stepped: 0.,
            ran: false,
            drawn: None,
            old: None,
            cache: PeekCache::default(),
            mount_gen: 0,
            wake: None,
            dirty: true,
            _told: told,
            _activation: activation,
        };
        this.look(cx);
        this
    }

    /// (By GPUI's clock, which a test can put forward.)
    fn now(&self, cx: &App) -> f64 {
        let now = cx.background_executor().now();
        now.duration_since(self.began).as_secs_f64()
    }

    fn on_detach(&mut self, mount_gen: u64, cx: &mut Context<Self>) {
        if self.mount_gen == mount_gen {
            self.clear_cache(None, cx);
        }
    }

    /// Drops cached loop textures and the active frame when `CueButton` leaves the tree or drops.
    pub(crate) fn clear_cache(&mut self, mut window: Option<&mut Window>, cx: &mut App) {
        drop_uncached(self.drawn.take(), window.as_deref_mut(), cx);
        self.cache.clear(window, cx);
        self.wake = None;
    }

    /// What the agents do now.
    fn look(&mut self, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let plain = store.chats_projects();
        let (mut waiting, mut finished) = (0, false);
        let mut at_work = HashSet::new();
        for thread in &store.workspace.threads {
            let needs = needs_the_person(thread, plain.contains(&thread.project_id));
            waiting += usize::from(needs);
            // (What it left running in the background is work too.)
            if is_at_work(thread) {
                at_work.insert(thread.id.clone());
            } else if self.at_work.contains(&thread.id) {
                if thread.status == ThreadStatus::WaitingApproval {
                    at_work.insert(thread.id.clone());
                } else if thread.status == ThreadStatus::Idle && thread.limit.is_none() {
                    // (Where the chat is open here, its last turn says how it went.)
                    let open = store.threads.get(&thread.id);
                    let model = open.and_then(|t| t.read(cx).model.as_ref());
                    match model.and_then(|m| m.last_turn()).map(|turn| turn.status) {
                        None | Some(TurnStatus::Completed) => finished = true,
                        Some(TurnStatus::Running) => _ = at_work.insert(thread.id.clone()),
                        Some(TurnStatus::Interrupted | TurnStatus::Failed) => {}
                    }
                }
            }
        }
        let works = store.workspace.threads.iter().any(is_at_work);
        let agents = match (waiting, works) {
            (1.., _) => Agents::Ask,
            (0, true) => Agents::Work,
            (0, false) => Agents::Rest,
        };
        self.at_work = at_work;
        let was = std::mem::replace(&mut self.waiting, waiting);
        if finished {
            self.finished = Some(self.now(cx));
        }
        if self.peek.tell(agents) || finished || was != waiting {
            self.dirty = true;
            cx.notify();
        }
    }

    /// His clock and his picture, for this frame.
    fn prepare(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = self.now(cx);
        let active = window.is_window_active();
        let less = cx.reduce_motion();
        self.peek.reduce(less);
        // (While he was out of sight it came and went.)
        if active && self.finished.take().is_some_and(|at| now - at < 1.) {
            self.peek.finished(now);
        } else if !active {
            self.finished = None;
        }
        let due = active && self.peek.next().is_some_and(|due| now >= due);
        let (moves, loops) = (self.peek.moves(), self.peek.loops());
        if active && (moves || due) {
            let ran = std::mem::replace(&mut self.ran, true);
            // (After a rest, or a hitch, he goes on from where he was.)
            let seconds = if ran { now - self.stepped } else { 1. / 60. };
            let most = if less { STILL } else { 0.1 };
            self.peek.step(seconds.clamp(0.001, most) as f32, now);
            self.stepped = now;
        } else {
            self.ran = false;
        }
        let p = Palette::of(cx);
        let inks = inks(&p, p.background, window);
        let dirty = std::mem::take(&mut self.dirty);
        // Static status/palette/motion-mode updates still paint while inactive;
        // ambient animation stepping and loop ticks only advance while active.
        let static_stale = dirty
            || self
                .drawn
                .as_ref()
                .is_none_or(|drawn| drawn.inks != inks || drawn.reduced != less);
        let anim_stale = active
            && (self.old.is_some()
                || self.drawn.as_ref().is_none_or(|drawn| {
                    moves || due || self.peek.moves() || (!less && loops && now - drawn.at >= LOOP)
                }));
        if static_stale || anim_stale {
            if !active && static_stale {
                self.peek.snap_static();
            }
            self.draw(inks, now, window, cx);
        } else if active && (!loops || less) && !self.cache.is_empty() {
            if self.drawn.as_ref().is_some_and(|d| d.cached.is_some()) {
                self.draw(inks, now, window, cx);
            } else {
                self.cache.clear(Some(window), cx);
            }
        }
        self.plan(now, window, cx);
    }

    fn draw(&mut self, inks: Inks, now: f64, window: &mut Window, cx: &mut Context<Self>) {
        let less = cx.reduce_motion();
        if !less && self.old.is_none() && self.peek.is_steady_loop() {
            let (key, sample_now) = peek_loop_key(now);
            if let Some(was) = &mut self.drawn
                && was.inks == inks
                && was.reduced == less
                && was.cached == Some(key)
                && self.cache.scope == Some(inks)
            {
                was.at = now;
                return;
            }
            drop_uncached(self.drawn.take(), Some(window), cx);
            let peek = &self.peek;
            let (origin, image) = self.cache.get_or_insert(inks, key, window, cx, || {
                aere_cue::draw_peek(peek, &inks, sample_now)
            });
            self.drawn = Some(Drawn {
                at: now,
                inks,
                reduced: less,
                origin,
                cached: Some(key),
                picture: None,
                image,
            });
            return;
        }

        let picture = aere_cue::draw_peek(&self.peek, &inks, now);
        if let Some(was) = &mut self.drawn
            && was.cached.is_none()
            && was.picture == picture
            && self.old.is_none()
        {
            // He is on the screen already.
            (was.at, was.inks, was.reduced) = (now, inks, less);
            if !self.peek.loops() || less {
                self.cache.clear(Some(window), cx);
            }
            return;
        }
        let was = self.drawn.take();
        let mut shown = None;
        if less && window.is_window_active() {
            // One pose fades into the next.
            let prev = was.as_ref().and_then(Drawn::snapshot);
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
        if !self.peek.loops() || less {
            self.cache.clear(Some(window), cx);
        }
        self.drawn = Some(Drawn {
            at: now,
            inks,
            reduced: less,
            origin,
            cached: None,
            picture,
            image,
        });
    }

    /// Has him drawn again when he moves on or is happy no more.
    fn plan(&mut self, now: f64, window: &Window, cx: &mut Context<Self>) {
        if !window.is_window_active() {
            self.wake = None;
            return;
        }
        let wait = if self.peek.moves() || self.old.is_some() {
            Some(if cx.reduce_motion() && self.old.is_none() {
                STILL
            } else if self.peek.is_interactive() || self.old.is_some() {
                FRAME
            } else {
                AMBIENT_FRAME
            })
        } else {
            // (What loops has its own clock: see `render`.)
            self.peek.next().map(|due| (due - now).max(0.001))
        };
        let Some(wait) = wait else {
            self.wake = None;
            return;
        };
        let due = now + wait;
        let is_planned = |(at, _): &(f64, Task<()>)| *at <= due && *at > now;
        if self.wake.as_ref().is_some_and(is_planned) {
            return;
        }
        let task = cx.spawn(async move |this, cx| {
            let wait = Duration::from_secs_f64(wait);
            cx.background_executor().timer(wait).await;
            _ = this.update(cx, |this, cx| {
                this.wake = None;
                cx.notify();
            });
        });
        self.wake = Some((due, task));
    }

    fn paint(&self, field: Bounds<Pixels>, window: &mut Window) {
        let Some(drawn) = &self.drawn else { return };
        let Some(image) = &drawn.image else { return };
        // (Fading, it is as large as both poses.)
        let own = image.size(0);
        let (mut x, mut y) = drawn.origin;
        if let Some((old, _)) = &self.old {
            (x, y) = (x.min(old.x), y.min(old.y));
        }
        let on = |v: f32| px(v / drawn.inks.pixels);
        let bounds = Bounds::new(
            field.origin + point(on(x as f32), on(y as f32)),
            size(on(own.width.0 as f32), on(own.height.0 as f32)),
        );
        let square = Default::default();
        if let Err(err) = window.paint_image(bounds, bounds, square, image.clone(), 0, false) {
            tracing::warn!("Cue's button: {err:#}");
        }
    }

    fn pointer(&mut self, to: Option<aere_cue::Point>, cx: &mut Context<Self>) {
        self.peek.pointer(to);
        if self.peek.moves() {
            self.dirty = true;
            cx.notify();
        }
    }

    fn press(&mut self, on: bool, cx: &mut Context<Self>) {
        self.peek.press(on);
        self.dirty = true;
        cx.notify();
    }

    fn hint(&self, cx: &App) -> String {
        match self.waiting {
            0 => match crate::keymap::hint("ask_agent", cx) {
                keys if keys.is_empty() => "Ask an agent".into(),
                keys => format!("Ask an agent ({keys})"),
            },
            waiting => format!("{waiting} waiting for you"),
        }
    }

    /// What he shows, whether anything of him goes on, and what stands beside him under the pointer.
    #[cfg(all(test, feature = "test-support"))]
    pub(super) fn shown(&self, cx: &App) -> (aere_cue::Face, bool, String) {
        let goes_on = self.peek.moves()
            || self.peek.loops()
            || self.peek.next().is_some()
            || self.wake.is_some();
        (*self.peek.shows().0, goes_on, self.hint(cx))
    }
}

impl Render for CueButton {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // (Under Reduce Motion, changes still happen immediately when `look` notifies.)
        if self.peek.loops() && window.is_window_active() {
            crate::spinner::keep_drawing(false, window, cx);
        }
        let (weak, async_cx) = (cx.weak_entity(), cx.to_async());
        window.with_global_id(ElementId::Name("cue-button-live".into()), |id, window| {
            window.with_element_state(id, |state: Option<DetachGuard>, _| {
                let guard = state.unwrap_or_else(|| {
                    self.mount_gen = self.mount_gen.wrapping_add(1);
                    let mount_gen = self.mount_gen;
                    DetachGuard::new(async_cx, move |cx| {
                        let _ = weak.update(cx, |this, cx| this.on_detach(mount_gen, cx));
                    })
                });
                ((), guard)
            });
        });
        let (before, after) = (cx.entity(), cx.entity());
        let hint = self.hint(cx);
        let place = std::rc::Rc::new(std::cell::Cell::new(None::<Bounds<Pixels>>));
        let set = place.clone();
        let button = div()
            .id("cue-button")
            .flex_none()
            .relative()
            .w(px(Peek::WIDTH))
            .h(px(Peek::HEIGHT))
            .cursor_pointer()
            .tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(hint.clone()).build(window, cx)
            })
            .on_hover(cx.listener(|this, on: &bool, _, cx| {
                if !on {
                    this.pointer(None, cx);
                    this.press(false, cx);
                }
            }))
            .on_mouse_move(
                cx.listener(move |this, e: &gpui_kit::MouseMoveEvent, _, cx| {
                    if let Some(on) = place.get() {
                        let to = e.position - on.origin;
                        this.pointer(Some(at(to.x.into(), to.y.into())), cx);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.press(true, cx)),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.press(false, cx)),
            )
            .claims_press()
            .says("New chat with Cue")
            .on_click(cx.listener(|this, _, _, cx| {
                _ = this.view.update(cx, |view, cx| view.ask_agent(cx));
            }))
            .child(
                canvas(
                    move |field, window, cx| {
                        set.set(Some(field));
                        before.update(cx, |this, cx| this.prepare(window, cx));
                    },
                    move |field, _, window, cx| after.read(cx).paint(field, window),
                )
                .size_full(),
            );
        #[cfg(all(test, feature = "test-support"))]
        let button = button.debug_selector(|| "cue button".into());
        button
    }
}

#[cfg(test)]
#[path = "cue_button_tests.rs"]
mod tests;
