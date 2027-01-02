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
    AnyElement, AnyWindowHandle, App, EntityId, Global, Hsla, IntoElement, ParentElement as _,
    RenderOnce, Styled as _, Transformation, Window, div, percentage, prelude::FluentBuilder as _,
};
use std::collections::HashMap;
use web_time::Duration;

/// The spinner's drawing (see `assets.rs`).
pub(crate) const SPOKES: &str = "spinner/spokes.svg";

/// The clock's tick. What fades is drawn on every one; the spinner moves on
/// every other (so spinner-only frames sleep `STEP_TICK` directly instead of
/// waking twice as often to skip odd ticks).
const TICK: Duration = Duration::from_millis(50);
const STEP_TICK: Duration = Duration::from_millis(100);

/// Static deterministic phase returned when Reduce Motion is enabled.
const REDUCED_PHASE: f32 = 0.0;

/// Spokes, and so steps to a turn: once round in 0.8 s.
const STEPS: u64 = 8;

#[derive(Default)]
struct Clock {
    /// Per-window ticks so an active window advancing its animations never
    /// advances or jumps a frozen inactive window's fade or spinner phase, and
    /// closed windows are pruned cleanly via `cx.windows()`.
    window_ticks: HashMap<AnyWindowHandle, u64>,
    /// The views drawn since they were last told to draw, paired with their
    /// window so each window's tick counter advances only while active.
    views: Vec<(AnyWindowHandle, EntityId)>,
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
    let win = window.window_handle();
    let view = window.current_view();
    if crate::theme::reduce_motion(cx) || !window.is_window_active() {
        if cx.has_global::<Clock>() {
            cx.global_mut::<Clock>().views.retain(|&(_, v)| v != view);
        }
        return;
    }
    let clock = cx.default_global::<Clock>();
    let entry = (win, view);
    if !clock.views.contains(&entry) {
        clock.views.push(entry);
    }
    clock.fading |= fading;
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
                let live_windows = cx.windows();
                let (views, was_fading) = {
                    let clock = cx.global_mut::<Clock>();
                    clock
                        .window_ticks
                        .retain(|win, _| live_windows.contains(win));
                    let was_fading = std::mem::take(&mut clock.fading);
                    let views = std::mem::take(&mut clock.views);
                    if views.is_empty() {
                        // Nothing that loops was drawn since the last time: it
                        // is off screen, or the window is. The next one drawn
                        // starts the clock again.
                        clock.running = false;
                        return None;
                    }
                    let mut ticked_windows = Vec::new();
                    for &(win, _) in &views {
                        if live_windows.contains(&win) && !ticked_windows.contains(&win) {
                            ticked_windows.push(win);
                            *clock.window_ticks.entry(win).or_insert(0) += step;
                        }
                    }
                    (views, was_fading)
                };
                for (_, view) in views {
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

/// Steps so far for this window. All that moves in steps within a window moves together.
fn step(window: &Window, cx: &mut App) -> u64 {
    keep_drawing(false, window, cx);
    let win = window.window_handle();
    cx.default_global::<Clock>()
        .window_ticks
        .get(&win)
        .copied()
        .unwrap_or(0)
        / 2
}

/// Where this moment is in a loop `period` long, from 0 to 1.
/// Returns a static reduced phase when Reduce Motion is enabled, and derives
/// active progress from this window's own ticks so inactive windows freeze
/// cleanly even while another window animates, with zero jump on reactivation.
fn phase(period: Duration, window: &Window, cx: &mut App) -> f32 {
    let win = window.window_handle();
    let view = window.current_view();
    if crate::theme::reduce_motion(cx) || period.is_zero() {
        if cx.has_global::<Clock>() {
            cx.global_mut::<Clock>().views.retain(|&(_, v)| v != view);
        }
        return REDUCED_PHASE;
    }
    keep_drawing(true, window, cx);
    let ticks = cx
        .default_global::<Clock>()
        .window_ticks
        .get(&win)
        .copied()
        .unwrap_or(0);
    let elapsed_ns = u128::from(ticks) * TICK.as_nanos();
    (elapsed_ns % period.as_nanos()) as f32 / period.as_nanos() as f32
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
    use gpui::{Context, Render, TestAppContext, VisualTestContext};
    use std::cell::Cell;
    use std::rc::Rc;

    struct Host {
        spinning: bool,
        fading: bool,
        draws: Rc<Cell<usize>>,
        last_phase: Rc<Cell<f32>>,
        _activation: gpui_kit::Subscription,
    }

    impl Render for Host {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            self.draws.set(self.draws.get() + 1);
            if self.spinning {
                if self.fading {
                    let p = phase(Duration::from_millis(1000), window, cx);
                    self.last_phase.set(p);
                } else {
                    keep_drawing(false, window, cx);
                }
            }
            div()
        }
    }

    #[gpui::test]
    fn spinner_clock_only_ticks_when_active_visible_and_not_reduced(cx: &mut TestAppContext) {
        let draws = Rc::new(Cell::new(0));
        let last_phase = Rc::new(Cell::new(-1.0f32));
        let (count, recorded_phase) = (draws.clone(), last_phase.clone());
        let (view, cx) = cx.add_window_view(|window, cx| {
            let _activation = cx.observe_window_activation(window, |_, _, cx| cx.notify());
            Host {
                spinning: true,
                fading: false,
                draws: count,
                last_phase: recorded_phase,
                _activation,
            }
        });
        cx.run_until_parked();

        // Inactive window must not spin the clock.
        assert!(!cx.read(is_running));
        let after_inactive = draws.get();
        cx.executor().advance_clock(Duration::from_secs(5));
        cx.run_until_parked();
        assert_eq!(draws.get(), after_inactive);

        // Activating the window restarts spinner ticking automatically (no manual notify),
        // and spinner-only sleeps STEP_TICK (100 ms), not 50 ms.
        cx.update(|window, _| window.activate_window());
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

        // Switch to fading mode: advances on 50 ms ticks, freezes across deactivation,
        // and resumes on reactivation without a phase jump.
        view.update(cx, |host, cx| {
            host.fading = true;
            cx.notify();
        });
        cx.run_until_parked();
        cx.executor().advance_clock(STEP_TICK);
        cx.run_until_parked();
        cx.executor().advance_clock(TICK);
        cx.run_until_parked();
        let active_phase = last_phase.get();
        assert!(active_phase > 0.0);

        // Deactivate: clock stops and ordinary redraws must NOT advance phase.
        cx.deactivate_window();
        cx.run_until_parked();
        cx.executor().advance_clock(TICK);
        cx.run_until_parked();
        assert!(!cx.read(is_running));
        let frozen_phase = last_phase.get();
        cx.executor().advance_clock(Duration::from_secs(5));
        view.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert_eq!(
            last_phase.get(),
            frozen_phase,
            "inactive redraw must not advance fade phase"
        );

        // Reactivate: resumes automatically from frozen phase with no jump.
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        assert!(cx.read(is_running));
        assert_eq!(
            last_phase.get(),
            frozen_phase,
            "reactivation must resume without a phase jump"
        );

        // Reduce Motion: returns static REDUCED_PHASE (0.0) even after earlier ticks
        // and never advances on redraws or clock advance.
        cx.update(|_, cx| cx.set_reduce_motion(true));
        view.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert_eq!(last_phase.get(), REDUCED_PHASE);
        cx.executor().advance_clock(TICK);
        cx.run_until_parked();
        assert!(!cx.read(is_running));
        cx.executor().advance_clock(Duration::from_secs(5));
        view.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert_eq!(last_phase.get(), REDUCED_PHASE);
        assert!(!cx.read(is_running));

        // Once nothing spins and motion is back on, clock stays stopped over 60s idle.
        view.update(cx, |host, cx| {
            host.spinning = false;
            cx.notify();
        });
        cx.update(|_, cx| cx.set_reduce_motion(false));
        cx.run_until_parked();
        assert!(!cx.read(is_running));
        let settled = draws.get();
        cx.executor().advance_clock(Duration::from_secs(60));
        cx.run_until_parked();
        assert_eq!(draws.get(), settled);
    }

    #[gpui::test]
    fn inactive_window_phase_stays_frozen_while_second_window_ticks(cx: &mut TestAppContext) {
        let phase_a = Rc::new(Cell::new(-1.0f32));
        let phase_b = Rc::new(Cell::new(-1.0f32));
        let win_a = cx.add_window(|window, cx| {
            let _activation = cx.observe_window_activation(window, |_, _, cx| cx.notify());
            Host {
                spinning: true,
                fading: true,
                draws: Rc::new(Cell::new(0)),
                last_phase: phase_a.clone(),
                _activation,
            }
        });
        let win_b = cx.add_window(|window, cx| {
            let _activation = cx.observe_window_activation(window, |_, _, cx| cx.notify());
            Host {
                spinning: true,
                fading: true,
                draws: Rc::new(Cell::new(0)),
                last_phase: phase_b.clone(),
                _activation,
            }
        });
        let view_b = win_b.root(cx).unwrap();
        cx.run_until_parked();

        // Advance window B while active, then switch activation to window A.
        win_b
            .update(cx, |_, window, _| window.activate_window())
            .unwrap();
        cx.run_until_parked();
        for _ in 0..3 {
            cx.executor().advance_clock(TICK);
            cx.run_until_parked();
        }
        let frozen_b = phase_b.get();
        assert!(frozen_b > 0.0);

        // Window A becomes active and ticks repeatedly; window B becomes inactive.
        VisualTestContext::from_window(win_b.into(), cx).deactivate_window();
        win_a
            .update(cx, |_, window, _| window.activate_window())
            .unwrap();
        cx.run_until_parked();
        for _ in 0..6 {
            cx.executor().advance_clock(TICK);
            cx.run_until_parked();
        }
        assert!(phase_a.get() > 0.0);

        // Redrawing inactive window B and then reactivating it must keep its
        // exact frozen phase without jumping to window A's tick count.
        view_b.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert_eq!(
            phase_b.get(),
            frozen_b,
            "inactive window B phase must not advance while window A ticks"
        );
        VisualTestContext::from_window(win_a.into(), cx).deactivate_window();
        win_b
            .update(cx, |_, window, _| window.activate_window())
            .unwrap();
        cx.run_until_parked();
        assert_eq!(
            phase_b.get(),
            frozen_b,
            "reactivating window B must resume from its own frozen phase"
        );

        // Closing window A prunes only the closed window's tick entry while
        // preserving live window B's phase.
        win_a
            .update(cx, |_, window, _| window.remove_window())
            .unwrap();
        cx.executor().advance_clock(TICK);
        cx.run_until_parked();
        let win_a_handle: AnyWindowHandle = win_a.into();
        let win_b_handle: AnyWindowHandle = win_b.into();
        cx.read(|cx| {
            let ticks = &cx.global::<Clock>().window_ticks;
            assert!(!ticks.contains_key(&win_a_handle));
            assert!(ticks.contains_key(&win_b_handle));
        });
    }
}
