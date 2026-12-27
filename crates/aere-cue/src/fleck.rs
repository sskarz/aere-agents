//! What flies off him: ticks of ink, the lines of speed behind him, a z, bits of paper. Each knows where it is at any moment, and is gone by itself.

use crate::body::{Point, at};
use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ink {
    Pen,
    Paper,
    Red,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    /// A tick of ink that flies so far away, at an angle (radians).
    Tick {
        angle: f32,
        reach: Range<f32>,
    },
    /// A line of speed behind him, trailing off to the left (-1) or to the right (1).
    Dash {
        toward: f32,
        length: f32,
    },
    Z,
    Paper {
        speed: Point,
        turns: f32,
        start: f32,
        side: f32,
    },
}

#[derive(Debug, Clone)]
pub struct Fleck {
    pub kind: Kind,
    pub ink: Ink,
    pub from: Point,
    /// Of him, when it flew off.
    pub scale: f32,
    /// By his clock.
    pub start: f32,
}

/// A line from one point to the other (a tick, a dash), or its own shape at `to`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shown {
    pub from: Point,
    pub to: Point,
    pub angle: f32,
    pub size: Point,
    pub opacity: f32,
}

impl Fleck {
    fn length(&self) -> f32 {
        match self.kind {
            Kind::Tick { .. } | Kind::Dash { .. } => 0.38,
            Kind::Z | Kind::Paper { .. } => 2.3,
        }
    }

    pub fn is_over(&self, now: f32) -> bool {
        now - self.start >= self.length()
    }

    /// None: not yet, or not any more.
    pub fn shown(&self, now: f32) -> Option<Shown> {
        let (t, from) = (now - self.start, self.from);
        let p = t / self.length();
        if !(0. ..1.).contains(&p) {
            return None;
        }
        // A line runs ahead of its own end, which catches up.
        let (ahead, behind) = (1. - (1. - p).powi(3), p * p);
        let ahead = ahead.max(behind + 0.02);
        let line = |from, to| Shown {
            from,
            to,
            angle: 0.,
            size: at(1., 1.),
            opacity: 1.,
        };
        Some(match &self.kind {
            Kind::Tick { angle, reach } => {
                let on = |part: f32| {
                    let far = reach.start + (reach.end - reach.start) * part;
                    at(from.x + far * angle.cos(), from.y + far * angle.sin())
                };
                line(on(behind), on(ahead))
            }
            Kind::Dash { toward, length } => {
                let on = |part: f32| at(from.x + toward * length * part, from.y);
                line(on(behind), on(ahead))
            }
            Kind::Z => {
                let to = at(
                    from.x + (26. + 22. * p + 5. * (p * 8.).sin()) * self.scale,
                    from.y - (6. + 48. * p) * self.scale,
                );
                let size = self.scale * (0.6 + 0.55 * p);
                Shown {
                    from: to,
                    to,
                    angle: 0.17 * (p * 6.).sin(),
                    size: at(size, size),
                    opacity: (p * 5.).min(1.) * ((1. - p) * 3.).min(1.),
                }
            }
            Kind::Paper {
                speed,
                turns,
                start,
                ..
            } => {
                // Up and out, then down no faster than paper falls.
                let (falls, pull) = (150., 620.);
                let sails = ((falls - speed.y) / pull).max(0.);
                let down = if t < sails {
                    speed.y * t + pull * t * t / 2.
                } else {
                    speed.y * sails + pull * sails * sails / 2. + falls * (t - sails)
                };
                let to = at(
                    from.x + speed.x * (1. - (-1.6 * t).exp()) / 1.6 + 6. * (t * 6. + start).sin(),
                    from.y + down,
                );
                Shown {
                    from: to,
                    to,
                    angle: start + turns * t,
                    size: at((t * 7. + start).cos().abs().max(0.12), 1.),
                    opacity: ((self.length() - t) * 2.).min(1.),
                }
            }
        })
    }
}
