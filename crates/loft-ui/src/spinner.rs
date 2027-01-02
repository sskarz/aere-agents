// Changed for Aere Agents.
//! Everything that moves in a loop, by one clock: the spinner, and what
//! fades (the "Thinking…" pulse, a waiting thread, a working subagent's halo).
//!
//! A frame is the whole window, laid out and painted again, and something
//! loops on screen for as long as an agent is at work. Left to itself each
//! looping thing asks for a frame at every refresh of the display: 120
//! windows a second, 42% of a CPU core (measured) for as long as any thread
//! ran. Here the clock decides when the window is drawn for them: twenty
//! times a second while something fades, ten while only spinners turn, and
//! not at all once nothing that loops is on screen (or the window is).
//!
//! So the spinner turns in steps, as the system's does: eight spokes, the
//! brightest leading and the rest fading behind it, one spoke on every
//! tenth of a second. Eight even spokes turning smoothly need sixty frames a
//! second to be seen to turn at all.

use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::{
    AnyElement, App, EntityId, Global, Hsla, IntoElement, ParentElement as _, RenderOnce,
    Styled as _, Transformation, Window, div, percentage, prelude::FluentBuilder as _,
};
use web_time::{Duration, Instant};

/// The spinner's drawing (see `assets.rs`).
pub(crate) const SPOKES: &str = "spinner/spokes.svg";

/// The clock's tick. What fades is drawn on every one; the spinner moves on
/// every other (so spinner-only frames sleep `STEP_TICK` directly instead of
/// waking twice as often to skip odd ticks).
const TICK: Duration = Duration::from_millis(50);
const STEP_TICK: Duration = Duration::from_millis(100);

/// Spokes, and so steps to a turn: once round in 0.8 s.
const STEPS: u64 = 8;

#[derive(Default)]
struct Clock {
    /// Ticks so far (it stops while nothing that loops is being drawn).
    ticks: u64,
    /// When the first looping thing was drawn: what fades goes by this.
    began: Option<Instant>,
    /// The views drawn since they were last told to draw, with something
    /// looping in them.
    views: Vec<EntityId>,
    /// One of them has something fading: it is told on every tick, not
    /// every other.
    fading: bool,
    /// The task that ticks is alive.
    running: bool,
}

impl Global for Clock {}

/// Have the view now being drawn drawn again at the clock's next tick (or
/// the one after, with nothing fading), starting the clock if it stopped.
/// Pauses when Reduce Motion is enabled or the window is inactive.
pub(crate) fn keep_drawing(fading: bool, window: &Window, cx: &mut App) {
    if crate::theme::reduce_motion(cx) || !window.is_window_active() {
        return;
    }
    let view = window.current_view();
    let clock = cx.default_global::<Clock>();
    if !clock.views.contains(&view) {
        clock.views.push(view);
    }
    clock.fading |= fading;
    clock.began.get_or_insert_with(Instant::now);
    if std::mem::replace(&mut clock.running, true) {
        return;
    }
    cx.spawn(async move |cx| {
        let mut next_step = cx.update(|cx| {
            if cx.global::<Clock>().fading {
                1u64
            } else {
                2u64
            }
        });
        loop {
            let wait = if next_step == 1 { TICK } else { STEP_TICK };
            cx.background_executor().timer(wait).await;
            let step = next_step;
            let next = cx.update(|cx| {
                let clock = cx.global_mut::<Clock>();
                clock.ticks += step;
                let was_fading = std::mem::take(&mut clock.fading);
                let views = std::mem::take(&mut clock.views);
                if views.is_empty() {
                    // Nothing that loops was drawn since the last time: it
                    // is off screen, or the window is. The next one drawn
                    // starts the clock again.
                    clock.running = false;
                    return None;
                }
                for view in views {
                    cx.notify(view);
                }
                Some(if was_fading { 1u64 } else { 2u64 })
            });
            match next {
                Some(step) => next_step = step,
                None => break,
            }
        }
    })
    .detach();
}

/// Whether the shared animation clock currently has an active timer loop.
#[cfg(test)]
pub(crate) fn is_running(cx: &App) -> bool {
    cx.try_global::<Clock>().is_some_and(|clock| clock.running)
}

/// Steps so far. All that moves in steps moves together.
fn step(window: &Window, cx: &mut App) -> u64 {
    keep_drawing(false, window, cx);
    cx.default_global::<Clock>().ticks / 2
}

/// Where this moment is in a loop `period` long, from 0 to 1.
fn phase(period: Duration, window: &Window, cx: &mut App) -> f32 {
    keep_drawing(true, window, cx);
    match cx.default_global::<Clock>().began {
        Some(began) if !period.is_zero() => {
            (began.elapsed().as_nanos() % period.as_nanos()) as f32 / period.as_nanos() as f32
        }
        // Nothing moves (the system's "reduce motion" is on).
        _ => 0.,
    }
}

/// Something that goes round a loop `period` long: `draw` makes it for a
/// point in the loop (0 to 1), and the clock has it drawn again as the loop
/// goes on.
pub(crate) fn looping(period: Duration, draw: impl FnOnce(f32) -> AnyElement + 'static) -> Looping {
    Looping {
        period,
        draw: Box::new(draw),
    }
}

/// Something that moves in steps, ten a second: `draw` makes it for a step,
/// counted from when the first such thing was drawn.
pub(crate) fn stepping(draw: impl FnOnce(u64) -> AnyElement + 'static) -> Stepping {
    Stepping(Box::new(draw))
}

#[derive(IntoElement)]
pub(crate) struct Stepping(Box<dyn FnOnce(u64) -> AnyElement>);

impl RenderOnce for Stepping {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        (self.0)(step(window, cx))
    }
}

#[derive(IntoElement)]
pub(crate) struct Looping {
    period: Duration,
    draw: Box<dyn FnOnce(f32) -> AnyElement>,
}

impl RenderOnce for Looping {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        (self.draw)(phase(self.period, window, cx))
    }
}

/// A turning loader.
#[derive(IntoElement)]
pub(crate) struct Spinner {
    size: Size,
    color: Option<Hsla>,
}

impl Spinner {
    pub(crate) fn new() -> Self {
        Self {
            size: Size::Medium,
            color: None,
        }
    }

    pub(crate) fn color(mut self, color: Hsla) -> Self {
        self.color = Some(color);
        self
    }
}

impl Sizable for Spinner {
    fn with_size(mut self, size: impl Into<Size>) -> Self {
        self.size = size.into();
        self
    }
}

impl RenderOnce for Spinner {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let turned = (step(window, cx) % STEPS) as f32 / STEPS as f32;
        div().child(
            Icon::empty()
                .path(SPOKES)
                .with_size(self.size)
                .when_some(self.color, |icon, color| icon.text_color(color))
                .transform(Transformation::rotate(percentage(turned))),
        )
    }
}

#[cfg(all(test, feature = "test-support"))]
mod tests {
    use super::*;
    use gpui::{Context, Render, TestAppContext};
    use std::cell::Cell;
    use std::rc::Rc;

    struct Host {
        spinning: bool,
        fading: bool,
        draws: Rc<Cell<usize>>,
    }

    impl Render for Host {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            self.draws.set(self.draws.get() + 1);
            if self.spinning {
                keep_drawing(self.fading, window, cx);
            }
            div()
        }
    }

    #[gpui::test]
    fn spinner_clock_only_ticks_when_active_visible_and_not_reduced(cx: &mut TestAppContext) {
        let draws = Rc::new(Cell::new(0));
        let count = draws.clone();
        let (view, cx) = cx.add_window_view(|_, _| Host {
            spinning: true,
            fading: false,
            draws: count,
        });
        cx.run_until_parked();

        // Inactive window must not spin the clock.
        assert!(!cx.read(is_running));
        let after_inactive = draws.get();
        cx.executor().advance_clock(Duration::from_secs(5));
        cx.run_until_parked();
        assert_eq!(draws.get(), after_inactive);

        // Active window with Reduce Motion enabled must not spin the clock.
        cx.update(|window, cx| {
            window.activate_window();
            cx.set_reduce_motion(true);
        });
        view.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert!(!cx.read(is_running));

        // Active window with motion enabled: spinner-only sleeps STEP_TICK (100 ms), not 50 ms.
        cx.update(|_, cx| cx.set_reduce_motion(false));
        view.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert!(cx.read(is_running));
        let before_tick = draws.get();
        cx.executor().advance_clock(TICK);
        cx.run_until_parked();
        assert_eq!(
            draws.get(),
            before_tick,
            "spinner-only clock must not wake at 50 ms"
        );
        cx.executor().advance_clock(TICK);
        cx.run_until_parked();
        assert_eq!(draws.get(), before_tick + 1);

        // Once nothing spins, the clock stops cleanly with zero idle wakeups.
        view.update(cx, |host, cx| {
            host.spinning = false;
            cx.notify();
        });
        cx.run_until_parked();
        cx.executor().advance_clock(STEP_TICK);
        cx.run_until_parked();
        assert!(!cx.read(is_running));
        let settled = draws.get();
        cx.executor().advance_clock(Duration::from_secs(60));
        cx.run_until_parked();
        assert_eq!(draws.get(), settled);
    }
}
