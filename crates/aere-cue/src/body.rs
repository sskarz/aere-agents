//! His body: a sheet of paper that leans, bends, is squashed, turns over and folds an ear, and eyes that say what he feels. Numbers on springs,
//! in the units of the Aere Agents icon: x from the middle of the card, y down from its upper edge.

use std::f32::consts::{PI, TAU};

/// How wide and high the card is.
pub const WIDTH: f32 = 79.;
pub const HEIGHT: f32 = 96.;
const HALF: f32 = WIDTH / 2.;
const RADIUS: f32 = 11.6;
/// He leans round a point this far over his foot.
const PIVOT: f32 = 40.;
/// How much of his corner folds down as an ear.
const EAR: f32 = 27.;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

pub const fn at(x: f32, y: f32) -> Point {
    Point { x, y }
}

/// He has no mouth: his eyes say it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Eyes {
    #[default]
    Open,
    Wide,
    Flat,
    Sad,
    Tired,
    Puzzled,
    // These are lines, not eyes.
    Shut,
    Happy,
    Squeezed,
    Dizzy,
}

impl Eyes {
    pub fn is_line(self) -> bool {
        matches!(
            self,
            Eyes::Shut | Eyes::Happy | Eyes::Squeezed | Eyes::Dizzy
        )
    }
}

/// The red mark at his corner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    Bang,
    Question,
}

/// What he shows while nothing else is going on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Face {
    pub eyes: Eyes,
    /// How far he leans (degrees).
    pub tilt: f32,
    /// How far he hangs over (radians).
    pub bend: f32,
    /// How tall he is: 1 as he is, less when something presses him down.
    pub squash: f32,
    /// The red check on his card: something is done.
    pub stamped: bool,
    pub mark: Option<Mark>,
    /// Words stand on his card.
    pub words: bool,
    /// A cloud beside him: he thinks.
    pub thinks: bool,
    /// The ink of his red line has run out.
    pub dry: bool,
    /// He isn't really here.
    pub pale: bool,
}

impl Default for Face {
    fn default() -> Self {
        Face {
            eyes: Eyes::Open,
            tilt: -6.,
            bend: 0.,
            squash: 1.,
            stamped: false,
            mark: None,
            words: false,
            thinks: false,
            dry: false,
            pale: false,
        }
    }
}

/// How something of him gets where it goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Feel {
    /// Well past its place and back: he comes up, ducks, leans, and a mark lands on him.
    Hop,
    Quiet,
    Soft,
    Eyes,
    Lid,
    /// What hangs from a finger.
    Swing,
    Bend,
    /// What hangs over.
    Limp,
    Squash,
    /// What slides along the edge.
    Slide,
}

impl Feel {
    /// Damping, and how fast (radians a second).
    fn numbers(self) -> (f32, f32) {
        match self {
            Feel::Hop => (0.5, 21.),
            Feel::Quiet => (0.86, 24.),
            Feel::Soft => (1., 9.),
            Feel::Eyes => (0.8, 26.),
            Feel::Lid => (1., 48.),
            Feel::Swing => (0.24, 10.),
            Feel::Bend => (0.2, 13.),
            Feel::Limp => (0.42, 8.),
            Feel::Squash => (0.26, 25.),
            Feel::Slide => (0.7, 13.),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Spring {
    pub value: f32,
    pub target: f32,
    pub speed: f32,
    pub feel: Feel,
}

impl Spring {
    pub const fn new(value: f32, feel: Feel) -> Self {
        Spring {
            value,
            target: value,
            speed: 0.,
            feel,
        }
    }

    pub fn is_still(&self) -> bool {
        self.value == self.target && self.speed == 0.
    }

    pub fn set(&mut self, value: f32) {
        (self.value, self.target, self.speed) = (value, value, 0.);
    }

    pub fn step(&mut self, seconds: f32) {
        if self.is_still() {
            return;
        }
        let (damping, omega) = self.feel.numbers();
        let mut left = seconds.min(0.064);
        while left > 1e-6 {
            let part = left.min(0.004);
            let pull =
                omega * omega * (self.target - self.value) - 2. * damping * omega * self.speed;
            self.speed += pull * part;
            self.value += self.speed * part;
            left -= part;
        }
        if (self.target - self.value).abs() < 2e-3 && self.speed.abs() < 2e-2 {
            self.set(self.target);
        }
    }
}

/// Everything of him that moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Tilt,
    Bend,
    Squash,
    /// Radians: half a turn shows his back.
    Turn,
    Ear,
    LookX,
    LookY,
    /// 1 is open.
    Lid,
    /// How far the lids hang over open eyes, and how they slant (below 0: up in the middle, as a sad face).
    Cap,
    Slant,
    Big,
    /// One eye larger than the other.
    Odd,
    Stamp,
    Mark,
    Ink,
    Pale,
    Words,
    Cloud,
}

const PARTS: usize = Part::Cloud as usize + 1;

#[derive(Debug)]
pub struct Body {
    springs: [Spring; PARTS],
    /// Changes are there at once ("reduce motion").
    pub snaps: bool,
    pub eyes: Eyes,
    pub badge: Mark,
}

impl Default for Body {
    fn default() -> Self {
        let mut springs = [Spring::new(0., Feel::Quiet); PARTS];
        for (part, value, feel) in [
            (Part::Tilt, Face::default().tilt, Feel::Hop),
            (Part::Bend, 0., Feel::Bend),
            (Part::Squash, 1., Feel::Squash),
            (Part::LookX, 0., Feel::Eyes),
            (Part::LookY, 0., Feel::Eyes),
            (Part::Lid, 1., Feel::Lid),
            (Part::Big, 1., Feel::Hop),
            (Part::Ear, 0., Feel::Hop),
            (Part::Odd, 0., Feel::Hop),
            (Part::Stamp, 0., Feel::Hop),
            (Part::Mark, 0., Feel::Hop),
            (Part::Cloud, 0., Feel::Hop),
            (Part::Ink, 1., Feel::Soft),
        ] {
            springs[part as usize] = Spring::new(value, feel);
        }
        Body {
            springs,
            snaps: false,
            eyes: Eyes::Open,
            badge: Mark::Bang,
        }
    }
}

impl Body {
    pub fn get(&self, part: Part) -> f32 {
        self.springs[part as usize].value
    }

    /// Its value, kept between 0 and 1.
    pub fn share(&self, part: Part) -> f32 {
        self.get(part).clamp(0., 1.)
    }

    pub fn target(&self, part: Part) -> f32 {
        self.springs[part as usize].target
    }

    pub fn is_still(&self) -> bool {
        self.springs.iter().all(Spring::is_still)
    }

    pub fn go(&mut self, part: Part, to: f32) {
        let spring = &mut self.springs[part as usize];
        if self.snaps {
            spring.set(to);
        } else {
            spring.target = to;
        }
    }

    pub fn go_as(&mut self, part: Part, to: f32, feel: Feel) {
        self.springs[part as usize].feel = feel;
        self.go(part, to);
    }

    pub fn set(&mut self, part: Part, to: f32) {
        self.springs[part as usize].set(to);
    }

    /// A push: it goes off and comes back.
    pub fn kick(&mut self, part: Part, speed: f32) {
        if !self.snaps {
            self.springs[part as usize].speed += speed;
        }
    }

    pub fn step(&mut self, seconds: f32) {
        for spring in &mut self.springs {
            spring.step(seconds);
        }
    }

    /// Everything is where it is going.
    pub fn arrive(&mut self) {
        for spring in &mut self.springs {
            spring.set(spring.target);
        }
    }

    pub fn show(&mut self, eyes: Eyes) {
        self.eyes = eyes;
        self.go(Part::Lid, if eyes.is_line() { 0. } else { 1. });
        self.go(
            Part::Cap,
            match eyes {
                Eyes::Flat => 0.55,
                Eyes::Sad => 0.46,
                Eyes::Tired => 0.74,
                _ => 0.,
            },
        );
        self.go(Part::Slant, if eyes == Eyes::Sad { -0.66 } else { 0. });
        self.go(Part::Big, if eyes == Eyes::Wide { 1.2 } else { 1. });
        self.go(Part::Odd, if eyes == Eyes::Puzzled { 1. } else { 0. });
    }

    pub fn look(&mut self, to: Point) {
        self.go(Part::LookX, to.x.clamp(-1., 1.));
        self.go(Part::LookY, to.y.clamp(-1., 1.));
    }

    pub fn stand(&self) -> Stand {
        self.stand_leaning(0.)
    }

    /// How he stands, leaning so many more degrees.
    pub fn stand_leaning(&self, more: f32) -> Stand {
        let squash = self.get(Part::Squash).clamp(0.3, 1.6);
        let (wide, facing) = (1. + (1. - squash) * 0.7, self.get(Part::Turn).cos());
        Stand {
            height: HEIGHT * squash,
            wide,
            facing,
            bend: self.get(Part::Bend),
            lean: (self.get(Part::Tilt) + more).to_radians(),
            scale: at(wide * facing.abs().max(0.05), squash),
        }
    }

    /// The point of the card under a point of the drawing (near enough: without the bend).
    pub fn under(&self, point: Point) -> Point {
        let (sin, cos) = (-self.get(Part::Tilt).to_radians()).sin_cos();
        let (x, y) = (point.x, point.y - (HEIGHT - PIVOT));
        at(
            (x * cos - y * sin).clamp(-HALF, HALF),
            (x * sin + y * cos + HEIGHT - PIVOT).clamp(0., HEIGHT),
        )
    }

    fn is_eared(&self) -> bool {
        self.get(Part::Ear) > 0.02 && self.get(Part::Turn).cos() >= 0.
    }

    /// The card as it stands, all round.
    pub fn outline(&self, stand: &Stand) -> Vec<Point> {
        let mut round = Vec::with_capacity(64);
        let across = |out: &mut Vec<Point>, a: Point, b: Point, count: u8| {
            out.extend((1..=count).map(|step| {
                let part = f32::from(step) / f32::from(count + 1);
                at(a.x + (b.x - a.x) * part, a.y + (b.y - a.y) * part)
            }));
        };
        let corner = |out: &mut Vec<Point>, x: f32, y: f32, from: f32| {
            out.extend((0..=8u8).map(|step| {
                let (sin, cos) = (from + 11.25 * f32::from(step)).to_radians().sin_cos();
                at(x + RADIUS * cos, y + RADIUS * sin)
            }));
        };
        let (w, h, r) = (HALF, HEIGHT, RADIUS);
        let eared = self.is_eared();
        if eared {
            round.push(at(EAR - w, 0.));
        }
        across(
            &mut round,
            at(if eared { EAR - w } else { r - w }, 0.),
            at(w - r, 0.),
            3,
        );
        corner(&mut round, w - r, r, 270.);
        // (Close enough together to bend.)
        across(&mut round, at(w, r), at(w, h - r), 8);
        corner(&mut round, w - r, h - r, 0.);
        across(&mut round, at(w - r, h), at(r - w, h), 3);
        corner(&mut round, r - w, h - r, 90.);
        across(
            &mut round,
            at(-w, h - r),
            at(-w, if eared { EAR } else { r }),
            8,
        );
        if eared {
            round.push(at(-w, EAR));
        } else {
            corner(&mut round, r - w, r, 180.);
        }
        for point in &mut round {
            *point = stand.at(point.x, point.y);
        }
        round
    }

    /// The corner that is folded down.
    pub fn ear(&self, stand: &Stand) -> Option<[Point; 3]> {
        let fold = self.get(Part::Ear).min(1.15) * EAR;
        self.is_eared().then(|| {
            [
                stand.at(EAR - HALF, 0.),
                stand.at(fold - HALF, fold),
                stand.at(-HALF, EAR),
            ]
        })
    }

    /// The red line, as far as its ink goes.
    pub fn rule(&self, stand: &Stand) -> Vec<Point> {
        let ink = self.share(Part::Ink);
        if ink <= 0.02 || stand.is_back() {
            return Vec::new();
        }
        let start = if self.is_eared() {
            EAR - 16. - HALF
        } else {
            -37.5
        };
        (0..=6u8)
            .map(|step| stand.at(start + (37.5 - start) * ink * f32::from(step) / 6., 18.))
            .collect()
    }

    /// What he writes, as far as he has got (0 to 1): short words, so that it doesn't read as a mouth. On his back is what he wrote before.
    pub fn words(&self, stand: &Stand, written: f32) -> Vec<Vec<Point>> {
        type Row = (f32, &'static [(u8, u8)]);
        const BACK: &[Row] = &[
            (26., &[(0, 16), (23, 41), (48, 58)]),
            (42., &[(0, 41), (48, 58)]),
            (58., &[(0, 24), (31, 44)]),
            (74., &[(0, 13), (20, 33), (40, 52)]),
        ];
        const FRONT: &[Row] = &[
            (69., &[(0, 13), (20, 33), (40, 52)]),
            (82., &[(0, 21), (28, 39)]),
        ];
        let (rows, mut left) = if stand.is_back() {
            (BACK, usize::MAX)
        } else if self.get(Part::Words) > 0.02 {
            (FRONT, (written.clamp(0., 1.) * 80.) as usize)
        } else {
            return Vec::new();
        };
        let mut words = Vec::new();
        for (y, row) in rows {
            for (from, to) in *row {
                let word: Vec<Point> = (*from..=*to)
                    .take(left)
                    .map(|x| {
                        let x = f32::from(x);
                        stand.at(x - 26., y + 2. * (x / 9. * TAU).sin())
                    })
                    .collect();
                left -= word.len().min(left);
                if word.len() > 1 {
                    words.push(word);
                }
            }
        }
        words
    }
}

/// How the card stands at one moment. A bent card lies along an arc, so it stays as long as it is.
#[derive(Debug)]
pub struct Stand {
    height: f32,
    wide: f32,
    facing: f32,
    bend: f32,
    lean: f32,
    /// How wide and high things on it look.
    pub scale: Point,
}

impl Stand {
    /// He turns his back.
    pub fn is_back(&self) -> bool {
        self.facing < 0.
    }

    /// 0 while he is seen from the side or from behind, to 1.
    pub fn front(&self) -> f32 {
        self.facing.max(0.)
    }

    /// Where a point of the card is.
    pub fn at(&self, x: f32, y: f32) -> Point {
        let facing = if self.facing.abs() < 0.05 {
            0.05
        } else {
            self.facing
        };
        let (across, along) = (x * self.wide * facing, (HEIGHT - y) / HEIGHT);
        let (sin, cos) = (self.bend * along).sin_cos();
        let (mut px, mut py) = if self.bend.abs() < 0.02 {
            (
                self.bend * along * along * self.height / 2.,
                -self.height * along,
            )
        } else {
            let radius = self.height / self.bend;
            (radius * (1. - cos), -radius * sin)
        };
        px += across * cos;
        py += across * sin + PIVOT;
        let (sin, cos) = self.lean.sin_cos();
        at(px * cos - py * sin, px * sin + py * cos + HEIGHT - PIVOT)
    }

    /// How a thing at this height is turned (radians).
    pub fn angle(&self, y: f32) -> f32 {
        self.lean + self.bend * (HEIGHT - y) / HEIGHT
    }
}

/// An angle brought to between half a turn either way.
pub fn half_turn(angle: f32) -> f32 {
    (angle + PI).rem_euclid(TAU) - PI
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bent_card_stays_as_long_as_it_is() {
        let mut body = Body::default();
        body.set(Part::Tilt, 0.);
        for bend in [-0.8, 0., 0.4, 0.8] {
            body.set(Part::Bend, bend);
            let stand = body.stand();
            let side: Vec<Point> = (0..=40u8)
                .map(|y| stand.at(0., HEIGHT * f32::from(y) / 40.))
                .collect();
            let long: f32 = side
                .windows(2)
                .map(|w| (w[1].x - w[0].x).hypot(w[1].y - w[0].y))
                .sum();
            assert!((long - HEIGHT).abs() < 0.5, "{bend}: {long}");
            assert!(
                (side[40].y - HEIGHT).abs() < 0.01,
                "his foot stays where it is"
            );
        }
    }

    #[test]
    fn turned_over_he_shows_his_back() {
        let mut body = Body::default();
        assert!(!body.rule(&body.stand()).is_empty());
        assert!(body.words(&body.stand(), 1.).is_empty());
        body.set(Part::Turn, PI);
        let stand = body.stand();
        assert!(stand.is_back());
        assert!(body.rule(&stand).is_empty());
        assert!(!body.words(&stand, 0.).is_empty(), "what he wrote");
    }

    #[test]
    fn he_writes_from_nothing_to_a_full_card() {
        let mut body = Body::default();
        body.set(Part::Words, 1.);
        let count = |written| -> usize {
            body.words(&body.stand(), written)
                .iter()
                .map(Vec::len)
                .sum()
        };
        assert_eq!(count(0.), 0);
        assert!(count(0.5) > 20 && count(0.5) < count(1.));
        assert_eq!(count(1.), count(9.));
    }

    #[test]
    fn a_spring_comes_to_rest_where_it_goes() {
        for feel in [Feel::Hop, Feel::Swing, Feel::Bend, Feel::Lid, Feel::Soft] {
            let mut spring = Spring::new(0., feel);
            spring.target = 100.;
            for _ in 0..600 {
                spring.step(1. / 60.);
            }
            assert!(spring.is_still(), "{feel:?}: {spring:?}");
            assert_eq!(spring.value, 100.);
        }
    }

    #[test]
    fn half_turns() {
        for (angle, short) in [(0.5, 0.5), (TAU + 0.5, 0.5), (PI + 0.5, 0.5 - PI)] {
            assert!((half_turn(angle) - short).abs() < 1e-5);
        }
    }
}
