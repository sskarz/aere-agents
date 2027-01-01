// Changed for Aere Agents: new here.
//! A paper note in flight (`Projects/ProjectNoteFlight.swift`): brief, decorative, takes no clicks,
//! and never flies under Reduce Motion. Time is `web_time` only; the animation ends by itself.

use std::collections::HashSet;
use web_time::{Duration, Instant};

/// The flight, then its dotted ink trail fading out (750 ms + 350 ms).
pub(crate) const FLIGHT: Duration = Duration::from_millis(750);
pub(crate) const TOTAL: Duration = Duration::from_millis(1_100);
/// So many dots stand along the arc.
pub(crate) const DOTS: usize = 9;
/// The arc lifts this many points above the line between its ends.
pub(crate) const LIFT: f32 = 12.;

/// Which way the note goes: to a thread, or back from it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FlightKind {
    Handoff,
    Report,
}

impl FlightKind {
    /// To the right for a handoff (the panel is there), to the left for a report back.
    pub(crate) fn is_outgoing(self) -> bool {
        matches!(self, Self::Handoff)
    }
}

/// One note in the air, from when it left until its trail is gone.
#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "the flight state is the tested model of the cue's lifecycle"
    )
)]
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Flight {
    pub id: String,
    pub kind: FlightKind,
    pub started: Instant,
}

#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "the flight state is the tested model of the cue's lifecycle"
    )
)]
impl Flight {
    pub(crate) fn new(id: String, kind: FlightKind, started: Instant) -> Self {
        Self { id, kind, started }
    }

    fn elapsed(&self, now: Instant) -> Duration {
        match now <= self.started {
            true => Duration::ZERO,
            false => now.duration_since(self.started),
        }
    }

    /// How far along the whole flight and trail is (`0..=1`), while it lasts.
    pub(crate) fn progress(&self, now: Instant) -> Option<f32> {
        let elapsed = self.elapsed(now);
        (elapsed < TOTAL).then(|| elapsed.as_secs_f32() / TOTAL.as_secs_f32())
    }

    /// The animation is over: nothing is drawn again and no timer is left.
    pub(crate) fn is_done(&self, now: Instant) -> bool {
        self.elapsed(now) >= TOTAL
    }
}

/// The notes that were already sent, and the one still in the air.
#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "the flight state is the tested model of the cue's lifecycle"
    )
)]
#[derive(Default)]
pub(crate) struct NoteFlight {
    current: Option<Flight>,
    seen: HashSet<String>,
}

#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "the flight state is the tested model of the cue's lifecycle"
    )
)]
impl NoteFlight {
    /// A note left: starts the flight, once per item. Reduce Motion skips it altogether.
    pub(crate) fn notice(
        &mut self,
        id: String,
        kind: FlightKind,
        now: Instant,
        reduce_motion: bool,
    ) -> Option<&Flight> {
        if reduce_motion {
            self.seen.insert(id);
            return None;
        }
        if !self.seen.insert(id.clone()) {
            return None;
        }
        if self.seen.len() > 64 {
            self.seen.clear();
            self.seen.insert(id.clone());
        }
        self.current = Some(Flight::new(id, kind, now));
        self.current.as_ref()
    }

    pub(crate) fn current(&self) -> Option<&Flight> {
        self.current.as_ref()
    }

    /// Drops the finished flight. True: something is still moving.
    pub(crate) fn tick(&mut self, now: Instant) -> bool {
        if self
            .current
            .as_ref()
            .is_some_and(|flight| flight.is_done(now))
        {
            self.current = None;
        }
        self.current.is_some()
    }

    pub(crate) fn is_idle(&self) -> bool {
        self.current.is_none()
    }
}

/// Slow, quick, slow.
pub(crate) fn ease(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    match t < 0.5 {
        true => 4. * t * t * t,
        false => 1. - (2. - 2. * t).powi(3) / 2.,
    }
}

/// When a share of the way is done (`ease`'s inverse).
pub(crate) fn moment(share: f32) -> f32 {
    let share = share.clamp(0., 1.);
    match share < 0.5 {
        true => (share / 4.).cbrt(),
        false => 1. - (2. * (1. - share)).cbrt() / 2.,
    }
}

/// The arc: `u` is how far along (eased), `lift` how high it rises.
pub(crate) fn arc(u: f32, lift: f32) -> (f32, f32) {
    (u, -2. * u * (1. - u) * lift)
}

/// A dot of the trail at its place on the arc and how visible it is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Dot {
    pub x: f32,
    pub y: f32,
    pub opacity: f32,
}

/// What one frame of the flight draws: where the note is, and the dots it has passed.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Frame {
    pub x: f32,
    pub y: f32,
    pub opacity: f32,
    pub dots: Vec<Dot>,
}

/// `along`: `0..=1` over [`TOTAL`].
pub(crate) fn frame(kind: FlightKind, along: f32, lift: f32) -> Frame {
    let along = along.clamp(0., 1.);
    let flight_share = (along * TOTAL.as_secs_f32() / FLIGHT.as_secs_f32()).clamp(0., 1.);
    let u = ease(flight_share);
    let (x, y) = arc(u, lift);
    let x = match kind.is_outgoing() {
        true => x,
        false => 1. - x,
    };
    let opacity = match flight_share {
        t if t <= 0.08 => t / 0.08,
        t if t >= 0.92 => (1. - t) / 0.08,
        _ => 1.,
    };
    let dots = (1..=DOTS)
        .filter_map(|index| {
            let share = index as f32 / (DOTS + 1) as f32;
            let passed = moment(share) * FLIGHT.as_secs_f32() / TOTAL.as_secs_f32();
            if along < passed {
                return None;
            }
            let fade = match along < passed + 0.02 {
                true => 0.5 * ((along - passed) / 0.02).clamp(0., 1.),
                false => 0.5 * (1. - (along - passed) / (1. - passed).max(0.001)).clamp(0., 1.),
            };
            if fade <= 0. {
                return None;
            }
            let (px, py) = arc(share, lift);
            Some(Dot {
                x: match kind.is_outgoing() {
                    true => px,
                    false => 1. - px,
                },
                y: py,
                opacity: fade,
            })
        })
        .collect();
    Frame {
        x,
        y,
        opacity,
        dots,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_flight_starts_runs_and_ends_without_leaving_work() {
        let now = Instant::now();
        let mut flights = NoteFlight::default();
        let started = flights
            .notice("item-1".into(), FlightKind::Handoff, now, false)
            .cloned();
        assert_eq!(started.as_ref().map(|f| f.id.as_str()), Some("item-1"));
        assert!(!flights.is_idle());
        // The same note doesn't fly twice.
        assert!(
            flights
                .notice("item-1".into(), FlightKind::Handoff, now, false)
                .is_none()
        );
        let flight = flights.current().cloned().expect("in the air");
        assert_eq!(flight.progress(now), Some(0.));
        let middle = now + FLIGHT / 2;
        let progress = flight.progress(middle).expect("still flying");
        assert!((progress - 0.5).abs() < 0.02, "{progress}");
        assert!(flights.tick(middle), "still moving");
        let ended = now + TOTAL + Duration::from_millis(1);
        assert!(!flights.tick(ended), "no frame is drawn after it ends");
        assert!(flights.is_idle());
        assert!(flight.progress(ended).is_none());
    }

    #[test]
    fn reduce_motion_never_starts_a_flight() {
        let now = Instant::now();
        let mut flights = NoteFlight::default();
        assert!(
            flights
                .notice("item-2".into(), FlightKind::Report, now, true)
                .is_none()
        );
        assert!(flights.is_idle());
        assert!(flights.current().is_none());
        assert!(!flights.tick(now));
        // And it stays skipped once asked again.
        assert!(
            flights
                .notice("item-2".into(), FlightKind::Report, now, true)
                .is_none()
        );
    }

    #[test]
    fn the_note_follows_the_arc_out_and_back_with_a_fading_trail() {
        assert_eq!(arc(0., LIFT), (0., 0.));
        assert_eq!(arc(1., LIFT), (1., 0.));
        assert_comparable(arc(0.5, LIFT).1, -LIFT / 2.);
        let out = frame(FlightKind::Handoff, 0.25, LIFT);
        let back = frame(FlightKind::Report, 0.25, LIFT);
        assert!(out.x > 0. && out.x < 1.);
        assert_comparable(out.x + back.x, 1.);
        assert_comparable(out.y, back.y);
        assert!(out.opacity > 0.9);
        assert!(!out.dots.is_empty());
        assert!(
            out.dots
                .iter()
                .all(|dot| dot.opacity > 0. && dot.opacity <= 0.5)
        );
        let first = frame(FlightKind::Handoff, 0., LIFT);
        assert_eq!(first.opacity, 0.);
        let last = frame(FlightKind::Handoff, 1., LIFT);
        assert_eq!(last.opacity, 0.);
        assert!(last.dots.iter().all(|dot| dot.opacity == 0.));
    }

    fn assert_comparable(one: f32, two: f32) {
        assert!((one - two).abs() < 0.001, "{one} != {two}");
    }
}
