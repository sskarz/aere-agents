//! What he does: small acts for what a person does with him (tap, hold, stroke, pull out, throw) and for what the agents do. Whoever shows him
//! says where he stands, passes on the pointer, and steps the clock while he isn't still. Standing still he costs nothing.
//!
//! An act is a list of moments; after it he goes back to his [`Face`].

use crate::body::{Body, Eyes, Face, Feel, HEIGHT, Part, Point, Spring, WIDTH, at, half_turn};
use crate::fleck::{Fleck, Ink, Kind};
use std::f32::consts::{PI, TAU};

/// How fast he falls (points per second, twice).
const GRAVITY: f32 = 2300.;
/// He is out of sight when so little of him is over the edge (points).
const UNDER: f32 = -26.;

/// Where he stands, in the coordinates of the view (y down).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Seat {
    /// The middle of his foot, along the edge.
    pub x: f32,
    /// The edge he looks over, and how far it goes.
    pub edge: f32,
    pub left: f32,
    pub right: f32,
    /// Of the icon's size.
    pub scale: f32,
    /// Where he can fly: from here down, and between the sides of the view.
    pub top: f32,
    pub field: (f32, f32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Sits,
    /// A finger is on him.
    Pressed,
    /// In the hand, out from behind the edge.
    Held,
    /// Thrown.
    Flies,
    /// On his way down as a sheet of paper falls, from side to side.
    Sails,
}

/// What goes on with him, as far as a finger on him means something else then.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Touch {
    #[default]
    Rests,
    Sleeps,
    Works,
    Asks,
    Stuck,
    Away,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Act {
    // What a person does.
    Tapped(u8),
    Startled,
    Glances,
    Points,
    CheersUp,
    Mumbles,
    Springs(f32),
    ComesUp { was_under: bool },
    Lands { dizzy: bool },
    Reels,
    Stroked,
    // What he does by himself.
    Hello,
    Fidgets(u8),
    Knocks,
    Dozes,
    TurnsPage,
    // What the app does.
    Sees,
    Agrees,
    Refuses,
    Finishes { big: bool },
    Fails,
    Stops,
    Back,
    Filled,
    Swallows,
    Wonders,
}

impl Act {
    /// He stops it when something else is to be shown.
    fn yields(self) -> bool {
        matches!(
            self,
            Act::Fidgets(_)
                | Act::Dozes
                | Act::Hello
                | Act::Knocks
                | Act::Glances
                | Act::Points
                | Act::CheersUp
                | Act::Mumbles
                | Act::TurnsPage
        )
    }

    /// Somebody is busy with him.
    pub fn is_touch(self) -> bool {
        matches!(
            self,
            Act::Tapped(_)
                | Act::Startled
                | Act::Glances
                | Act::Points
                | Act::CheersUp
                | Act::Mumbles
                | Act::Springs(_)
                | Act::ComesUp { .. }
                | Act::Lands { .. }
                | Act::Reels
                | Act::Stroked
        )
    }
}

/// One thing in an act.
#[derive(Debug, Clone, Copy)]
enum Do {
    Show(Eyes),
    Go(Part, f32),
    GoAs(Part, f32, Feel),
    Set(Part, f32),
    Kick(Part, f32),
    Look(f32, f32),
    LookFree,
    Blink,
    Jump(f32),
    Nod,
    /// Round once, in so many seconds.
    TurnOver(f32),
    /// Head over heels.
    Roll,
    /// So much of him shows over the edge: 1 is all.
    Rise(f32, Feel),
    Sit,
    Grip(f32),
    Slide(f32),
    Push(f32),
    Knock,
    Ticks,
    Streak(f32),
    Confetti,
    Z(Ink),
    /// As he is when nothing goes on.
    Settle,
    Pose(Part),
}

#[derive(Debug, Default)]
struct Script {
    length: f32,
    /// His eyes where nothing moves ("reduce motion").
    still: Eyes,
    moments: Vec<(f32, Do)>,
    /// He staggers, from and to.
    reels: Option<(f32, f32)>,
}

impl Script {
    fn new(length: f32, still: Eyes) -> Self {
        Script {
            length,
            still,
            ..Script::default()
        }
    }

    fn at(&mut self, time: f32, does: &[Do]) {
        self.moments.extend(does.iter().map(|d| (time, *d)));
    }

    /// He shakes it off.
    fn shake(&mut self, start: f32, turns: [f32; 3], every: f32) {
        for (index, turn) in (0u8..).zip(turns.into_iter().chain([0.])) {
            self.at(
                start + every * f32::from(index),
                &[Do::Go(Part::Turn, turn)],
            );
        }
    }

    fn wave(&mut self, start: f32) {
        self.at(start, &[Do::Show(Eyes::Happy), Do::Go(Part::Tilt, 6.)]);
        for (time, fold) in [(0., 1.), (0.17, 0.3), (0.32, 1.), (0.49, 0.3), (0.64, 0.)] {
            self.at(start + time, &[Do::Go(Part::Ear, fold)]);
        }
        self.length = start + 0.84;
    }

    fn dizzy_until(&mut self, end: f32) {
        self.at(end, &[Do::Show(Eyes::Squeezed)]);
        self.shake(end, [0.6, -0.6, 0.4], 0.11);
        self.at(end + 0.33, &[Do::Show(Eyes::Open)]);
    }
}

#[derive(Debug)]
struct Run {
    act: Act,
    start: f32,
    script: Script,
    done: usize,
}

#[derive(Debug, Clone, Copy, Default)]
struct Press {
    at: Point,
    time: f32,
    slide: f32,
    dip: f32,
    asleep: bool,
    moved: bool,
}

/// Moves to and fro: which way it went last, and when it turned.
#[derive(Debug, Default)]
struct Rub {
    way: f32,
    turns: Vec<f64>,
}

impl Rub {
    fn goes(&mut self, by: f32, now: f64, keeps: f64) -> usize {
        let way = by.signum();
        if self.way != 0. && way != self.way {
            self.turns.push(now);
        }
        self.way = way;
        self.turns.retain(|t| now - t < keeps);
        self.turns.len()
    }
}

#[derive(Debug, Clone, Copy)]
struct Circle {
    at: Point,
    angle: f32,
    time: f64,
    round: f32,
}

#[derive(Debug)]
pub struct Play {
    pub body: Body,
    face: Face,
    /// Where he looks between his acts.
    look: Point,
    /// He leans over to something (degrees).
    lean: f32,
    pub touch: Touch,
    seat: Option<Seat>,
    state: State,
    now: f32,
    pub(crate) flecks: Vec<Fleck>,
    chance: u32,

    /// The middle of his foot while he is out.
    place: Point,
    speed: Point,
    spin: f32,
    sway: f32,
    thrown: bool,

    /// How much of him is over the edge (points), and how far he is from there: along the edge, and down.
    up: Spring,
    slide: Spring,
    dip: Spring,
    hop: (f32, f32),
    /// His fingertips on the edge, and where they hold it while he is pulled.
    grip: Spring,
    grip_at: Option<f32>,

    run: Option<Run>,
    gaze: Option<Point>,
    flip: Option<(f32, f32)>,
    blinks: Option<f32>,
    /// When he was stroked last.
    stroked: f32,
    touched: bool,

    pointer: Option<Point>,
    press: Press,
    trail: Vec<(f32, Point)>,
    rub: Rub,
    /// The point of the card the finger holds, and how far that is from the finger still.
    held: (Point, Point),
    taps: (u8, f32),
    strokes: Rub,
    circle: Option<Circle>,
    hovered: bool,
}

impl Default for Play {
    fn default() -> Self {
        Play {
            body: Body::default(),
            face: Face::default(),
            look: Point::default(),
            lean: 0.,
            touch: Touch::Rests,
            seat: None,
            state: State::Sits,
            now: 0.,
            flecks: Vec::new(),
            chance: 0x2545_f491,
            place: Point::default(),
            speed: Point::default(),
            spin: 0.,
            sway: 0.,
            thrown: false,
            up: Spring::new(UNDER, Feel::Hop),
            slide: Spring::new(0., Feel::Slide),
            dip: Spring::new(0., Feel::Hop),
            hop: (0., 0.),
            grip: Spring::new(0., Feel::Hop),
            grip_at: None,
            run: None,
            gaze: None,
            flip: None,
            blinks: None,
            stroked: 0.,
            touched: false,
            pointer: None,
            press: Press::default(),
            trail: Vec::new(),
            rub: Rub::default(),
            held: Default::default(),
            taps: (0, -10.),
            strokes: Rub::default(),
            circle: None,
            hovered: false,
        }
    }
}

impl Play {
    // Where he is.

    pub fn seat(&self) -> Option<&Seat> {
        self.seat.as_ref()
    }

    pub fn state(&self) -> State {
        self.state
    }

    /// His own clock: it stands still when he does.
    pub fn now(&self) -> f32 {
        self.now
    }

    pub fn act(&self) -> Option<Act> {
        self.run.as_ref().map(|run| run.act)
    }

    pub fn face(&self) -> &Face {
        &self.face
    }

    /// Out from behind his edge.
    pub fn is_out(&self) -> bool {
        matches!(self.state, State::Held | State::Flies | State::Sails)
    }

    fn scale(&self) -> f32 {
        self.seat.map_or(1., |seat| seat.scale)
    }

    /// The middle of his foot.
    pub fn foot(&self) -> Point {
        match self.seat {
            Some(seat) if !self.is_out() => at(
                seat.x + self.slide.value,
                self.rest_foot(&seat) + self.dip.value + self.hop.0,
            ),
            _ => self.place,
        }
    }

    /// Where his foot is while nothing goes on.
    fn rest_foot(&self, seat: &Seat) -> f32 {
        seat.edge - self.up.value + HEIGHT * seat.scale
    }

    /// Where along the edge he comes to rest.
    pub fn rests_at(&self) -> f32 {
        self.seat.map_or(0., |seat| seat.x) + self.slide.target
    }

    /// Nothing of him can be seen, and nothing is about to be.
    pub fn is_gone(&self) -> bool {
        self.seat.is_none()
            || (!self.is_out()
                && self.up.value < -20.
                && self.up.is_still()
                && self.flecks.is_empty()
                && self.run.is_none())
    }

    /// A point of the card, in the view.
    fn point(&self, x: f32, y: f32) -> Point {
        let (on, foot, scale) = (self.body.stand().at(x, y), self.foot(), self.scale());
        at(foot.x + on.x * scale, foot.y + (on.y - HEIGHT) * scale)
    }

    /// Whether this is on the part of him that shows.
    pub fn is_on(&self, point: Point) -> bool {
        let Some(seat) = self.seat else { return false };
        let (middle, scale) = (self.point(0., 48.), seat.scale);
        (point.x - middle.x).abs() < 46. * scale
            && (point.y - middle.y).abs() < 56. * scale
            && (self.is_out() || point.y < seat.edge)
    }

    /// What of him can be pressed: left, top, right, bottom.
    pub fn reach(&self) -> Option<[f32; 4]> {
        let seat = self.seat?;
        let (middle, scale) = (self.point(0., 48.), seat.scale);
        let mut bottom = middle.y + 56. * scale;
        if !self.is_out() {
            bottom = bottom.min(seat.edge);
        }
        let top = middle.y - 56. * scale;
        (bottom > top + 1.).then_some([middle.x - 46. * scale, top, middle.x + 46. * scale, bottom])
    }

    /// The middle of each fingertip that shows on the edge, and how far they are over it (0 to 1).
    pub(crate) fn fingers(&self) -> Option<([Point; 4], f32)> {
        let seat = self.seat.filter(|_| self.grip.value > 0.03)?;
        let x = self.grip_at.unwrap_or(self.foot().x);
        let tip = |by: f32| at(x + by * seat.scale, seat.edge);
        Some((
            [tip(-37.), tip(-24.5), tip(24.5), tip(37.)],
            self.grip.value,
        ))
    }

    /// Nothing moves, and nothing is going to.
    pub fn is_still(&self) -> bool {
        let rests = match self.state {
            State::Sits => true,
            State::Held => self.hangs(),
            _ => false,
        };
        rests
            && self.run.is_none()
            && self.flip.is_none()
            && self.blinks.is_none()
            && self.flecks.is_empty()
            && self.hop == (0., 0.)
            && [self.up, self.slide, self.dip, self.grip]
                .iter()
                .all(Spring::is_still)
            && self.body.is_still()
    }

    /// He breathes, and little else: a slower clock will do.
    pub fn is_slow(&self) -> bool {
        self.act() == Some(Act::Dozes)
    }

    /// Somebody was busy with him since this was asked last.
    pub fn take_touched(&mut self) -> bool {
        std::mem::take(&mut self.touched)
    }

    // What the view says.

    /// Changes are there at once, and an act is one pose for a moment ("reduce motion").
    pub fn reduce(&mut self, on: bool) {
        self.body.snaps = on;
    }

    pub fn is_reduced(&self) -> bool {
        self.body.snaps
    }

    /// Where he stands now. None: nowhere, and he is at his place again.
    pub fn sit_at(&mut self, seat: Option<Seat>) {
        let was = std::mem::replace(&mut self.seat, seat);
        if seat.is_none() {
            return self.recall();
        }
        if was != seat
            && self.state == State::Sits
            && let Some((low, high)) = self.range()
        {
            let to = self.slide.target.clamp(low, high);
            self.slide_to(to);
        }
    }

    /// So much of him shows over the edge (points). None: he is under it.
    pub fn rise(&mut self, up: Option<f32>) {
        let to = up.unwrap_or(UNDER);
        self.up.feel = if up.is_some() { Feel::Hop } else { Feel::Quiet };
        if self.body.snaps {
            self.up.set(to);
        } else {
            self.up.target = to;
        }
    }

    /// How much of him shows once he is where he goes.
    pub fn rises_to(&self) -> f32 {
        self.up.target
    }

    /// He is under the edge, at once.
    pub fn hide(&mut self) {
        self.up.set(UNDER);
    }

    pub fn show(&mut self, face: Face) {
        if self.face == face {
            return;
        }
        self.face = face;
        if self.run.as_ref().is_some_and(|run| !run.act.yields()) {
            return;
        }
        self.run = None;
        if self.state == State::Sits {
            self.settle();
        }
    }

    /// Where he looks between his acts (-1 to 1 each way), and how far he leans over to it (degrees).
    pub fn look(&mut self, to: Point, lean: f32) {
        if (self.look, self.lean) == (to, lean) {
            return;
        }
        (self.look, self.lean) = (to, lean);
        self.apply_look();
        if self.run.is_none() && self.state == State::Sits {
            self.body.go(Part::Tilt, self.face.tilt + lean);
        }
    }

    /// He looks at a point of the view.
    pub fn toward(&self, point: Point) -> Point {
        let (foot, scale) = (self.foot(), self.scale());
        let (dx, dy) = (point.x - foot.x, point.y - (foot.y - 54. * scale));
        let far = dx.hypot(dy).max(1.);
        let part = (far / (90. * scale)).min(1.);
        at(dx / far * part, dy / far * part)
    }

    /// He is at his place again, at once.
    pub fn recall(&mut self) {
        (self.run, self.flip, self.grip_at, self.blinks) = (None, None, None, None);
        self.flecks.clear();
        self.hop = (0., 0.);
        for spring in [&mut self.slide, &mut self.dip, &mut self.grip] {
            spring.set(0.);
        }
        self.body.set(Part::Turn, 0.);
        self.state = State::Sits;
        self.thrown = false;
        self.settle();
        self.body.arrive();
    }

    /// Snaps to the current static pose without running acts or advancing time.
    pub fn snap_static(&mut self) {
        self.recall();
        self.up.set(self.up.target);
    }

    // The clock.

    pub fn step(&mut self, seconds: f32) {
        let Some(seat) = self.seat else { return };
        self.now += seconds;
        self.step_act();
        for spring in [&mut self.up, &mut self.slide, &mut self.dip, &mut self.grip] {
            spring.step(seconds);
        }
        if self.blinks.is_some_and(|end| self.now >= end) {
            self.blinks = None;
            if !self.body.eyes.is_line() {
                self.body.go(Part::Lid, 1.);
            }
        }
        self.body.step(seconds);
        self.step_flip();
        let time = seconds.min(0.1);
        match self.state {
            State::Sits => self.step_hop(time),
            State::Pressed => self.step_press(&seat),
            State::Held => self.step_held(time),
            State::Flies | State::Sails => self.step_flight(time, &seat),
        }
        let now = self.now;
        self.flecks.retain(|fleck| !fleck.is_over(now));
        if now > 3600. && self.state == State::Sits && self.is_still() {
            self.rewind();
        }
    }

    /// His clock begins again: after days of it the steps would be too small for its number.
    fn rewind(&mut self) {
        (self.now, self.stroked) = (0., -9.);
        self.trail.clear();
        self.rub = Rub::default();
        self.forget_taps();
    }

    /// The next tap is the first one again.
    pub fn forget_taps(&mut self) {
        self.taps = (0, -9.);
    }

    fn step_hop(&mut self, time: f32) {
        let mut left = time;
        while left > 1e-6 && self.hop != (0., 0.) {
            let dt = left.min(0.016);
            self.hop.1 += GRAVITY * dt;
            self.hop.0 += self.hop.1 * dt;
            if self.hop.0 >= 0. {
                self.body.kick(Part::Squash, -(self.hop.1 / 90.).min(9.));
                self.hop = (0., 0.);
            }
            left -= dt;
        }
    }

    fn step_flip(&mut self) {
        let Some((from, length)) = self.flip else {
            return;
        };
        let part = ((self.now - from) / length).min(1.);
        let eased = if part < 0.5 {
            2. * part * part
        } else {
            1. - (2. - 2. * part).powi(2) / 2.
        };
        self.body
            .set(Part::Turn, if part < 1. { TAU * eased } else { 0. });
        if part >= 1. {
            self.flip = None;
        }
    }

    // Acts.

    fn apply_look(&mut self) {
        if self.state == State::Sits {
            self.body.look(self.gaze.unwrap_or(self.look));
        }
    }

    /// As he sits while nothing is going on.
    fn settle(&mut self) {
        let share = |on: bool| if on { 1. } else { 0. };
        let face = self.face;
        self.gaze = None;
        self.apply_look();
        let body = &mut self.body;
        if self.flip.is_none() {
            body.go(Part::Turn, 0.);
        }
        body.go_as(Part::Tilt, face.tilt + self.lean, Feel::Hop);
        body.go_as(Part::Bend, face.bend, Feel::Bend);
        body.go_as(Part::Squash, face.squash, Feel::Squash);
        body.go(Part::Ear, 0.);
        body.show(face.eyes);
        if let Some(mark) = face.mark {
            body.badge = mark;
        }
        body.go(Part::Mark, share(face.mark.is_some()));
        body.go(Part::Stamp, share(face.stamped));
        body.go(Part::Ink, if face.dry { 0.07 } else { 1. });
        body.go(Part::Pale, share(face.pale));
        body.go(Part::Words, share(face.words));
        body.go(Part::Cloud, share(face.thinks));
        self.dip.feel = Feel::Hop;
        self.dip_to(0.);
        self.grip_to(0.);
        self.grip_at = None;
    }

    fn dip_to(&mut self, to: f32) {
        if self.body.snaps {
            self.dip.set(to);
        } else {
            self.dip.target = to;
        }
    }

    fn grip_to(&mut self, to: f32) {
        if self.body.snaps {
            self.grip.set(to);
        } else {
            self.grip.target = to;
        }
    }

    fn slide_to(&mut self, to: f32) {
        if self.body.snaps {
            self.slide.set(to);
        } else {
            self.slide.target = to;
        }
    }

    fn step_act(&mut self) {
        let Some(mut run) = self.run.take() else {
            return;
        };
        let time = self.now - run.start;
        while let Some((_, does)) = run.script.moments.get(run.done).filter(|m| m.0 <= time) {
            let does = *does;
            run.done += 1;
            self.does(does);
        }
        if let Some((from, to)) = run.script.reels
            && (from..to).contains(&time)
        {
            let fades = 1. - (time - from) / (to - from);
            let (sin, cos) = ((time - from) * 9.).sin_cos();
            self.body.go(Part::Tilt, sin * 15. * fades);
            self.body.go(Part::Bend, cos * 0.3 * fades);
        }
        if run.act == Act::Stroked && run.script.length.is_infinite() {
            // For as long as the hand goes on.
            let hand = self.pointer.filter(|_| self.now - self.stroked < 0.65);
            if let Some(hand) = hand.filter(|_| !self.body.snaps) {
                let x = (hand.x - self.foot().x) / (WIDTH / 2. * self.scale());
                self.body.go(Part::Tilt, 13. * x.clamp(-1., 1.));
                self.body.go(Part::Bend, 0.3 * x.clamp(-1., 1.));
            } else if hand.is_none() {
                run.script.length = time + 0.5;
                self.does(Do::Go(Part::Squash, 1.));
                self.does(Do::Jump(12.));
            }
        }
        if time < run.script.length {
            self.run = Some(run);
            return;
        }
        self.settle();
        self.touched |= run.act.is_touch();
    }

    /// False: he can't be seen, or is in somebody's hand.
    pub fn perform(&mut self, act: Act) -> bool {
        if self.state != State::Sits || self.seat.is_none() {
            return false;
        }
        self.flip = None;
        self.body.set(Part::Turn, 0.);
        self.gaze = None;
        let mut script = self.script(act);
        if self.body.snaps {
            // One pose, for a moment.
            script.moments.clear();
            script.reels = None;
            script.length = if act == Act::Stroked {
                f32::INFINITY
            } else {
                1.1
            };
            self.body.show(script.still);
        }
        // (Moments at the same time stay in their order.)
        script.moments.sort_by(|a, b| a.0.total_cmp(&b.0));
        self.run = Some(Run {
            act,
            start: self.now,
            script,
            done: 0,
        });
        self.step_act();
        true
    }

    fn does(&mut self, what: Do) {
        let still = self.body.snaps;
        match what {
            Do::Show(eyes) => self.body.show(eyes),
            Do::Go(part, to) => self.body.go(part, to),
            Do::GoAs(part, to, feel) => self.body.go_as(part, to, feel),
            Do::Set(part, to) => self.body.set(part, to),
            Do::Kick(part, speed) => self.body.kick(part, speed),
            Do::Look(x, y) => {
                self.gaze = Some(at(x, y));
                self.apply_look();
            }
            Do::LookFree => {
                self.gaze = None;
                self.apply_look();
            }
            Do::Blink => self.blink(),
            Do::Rise(part, feel) => {
                self.dip.feel = feel;
                self.dip_to(self.up.target - part * HEIGHT * self.scale());
            }
            Do::Sit => {
                self.dip.feel = Feel::Hop;
                self.dip_to(0.);
            }
            Do::Grip(to) => self.grip_to(to),
            Do::Slide(to) => self.slide_to(to),
            Do::Settle => self.settle(),
            Do::Pose(part) => match part {
                Part::Bend => self.body.go_as(part, self.face.bend, Feel::Limp),
                _ => {
                    let marked = self.face.mark.is_some();
                    self.body.go(Part::Mark, if marked { 1. } else { 0. });
                }
            },
            // What is only motion.
            _ if still => {}
            Do::Jump(height) => {
                self.hop.1 = -(2. * GRAVITY * height * self.scale()).sqrt();
                self.body.kick(Part::Squash, 5.);
            }
            Do::Nod => {
                self.dip.speed += 260. * self.scale();
                self.body.kick(Part::Tilt, 60.);
            }
            Do::TurnOver(length) => self.flip = Some((self.now, length)),
            Do::Roll => {
                let tilt = self.body.get(Part::Tilt);
                self.body.set(Part::Tilt, tilt - 360.);
                self.body.go_as(Part::Tilt, -4., Feel::Soft);
            }
            Do::Push(speed) => self.slide.speed += speed * self.scale(),
            Do::Knock => {
                self.body.kick(Part::Tilt, 170.);
                self.dip.speed += 120. * self.scale();
            }
            Do::Ticks => self.ticks(),
            Do::Streak(way) => self.streak(way),
            Do::Confetti => self.confetti(),
            Do::Z(ink) => self.fly(Kind::Z, ink, self.head()),
        }
    }

    pub fn blink(&mut self) {
        if !self.body.snaps && !self.body.eyes.is_line() {
            self.blinks = Some(self.now + 0.085);
            self.body.go(Part::Lid, 0.);
        }
    }

    fn script(&self, act: Act) -> Script {
        use Do::*;
        let new = Script::new;
        match act {
            Act::Tapped(1) => {
                let mut s = new(0.63, Eyes::Open);
                s.at(0., &[Look(0., 0.), Kick(Part::Squash, -7.), Blink]);
                s.at(0.13, &[Jump(11.)]);
                s
            }
            Act::Tapped(2) => {
                let mut s = new(0.68, Eyes::Happy);
                s.at(0., &[Kick(Part::Squash, -6.), Show(Eyes::Happy), Jump(20.)]);
                for (time, tilt) in [(0., 7.), (0.12, -13.), (0.24, 5.), (0.36, -9.)] {
                    s.at(time, &[Go(Part::Tilt, tilt)]);
                }
                s
            }
            Act::Tapped(3) => {
                let mut s = new(1.06, Eyes::Happy);
                s.at(0., &[Go(Part::Squash, 0.8)]);
                s.at(0.08, &[Go(Part::Squash, 1.), Jump(44.), TurnOver(0.48)]);
                s.at(0.56, &[Show(Eyes::Happy)]);
                s
            }
            Act::Tapped(4) => {
                // He would rather sit over there.
                let mut s = new(1.16, Eyes::Flat);
                let (low, high) = self.range().unwrap_or_default();
                let from = self.slide.target;
                let way = if from - low > high - from { -1. } else { 1. };
                let to = (from + way * 92. * self.scale()).clamp(low, high);
                s.at(
                    0.,
                    &[
                        Slide(to),
                        Jump(26.),
                        Streak(way),
                        Show(Eyes::Squeezed),
                        Go(Part::Tilt, 14. * way),
                    ],
                );
                s.at(0.36, &[Show(Eyes::Flat), Look(-0.9 * way, 0.)]);
                s
            }
            Act::Tapped(_) => {
                // He has had enough, and looks whether you are still there.
                let mut s = new(3.36, Eyes::Flat);
                s.at(0., &[Rise(-0.12, Feel::Quiet)]);
                s.at(1., &[Rise(0.54, Feel::Quiet), Grip(1.), Go(Part::Tilt, 0.)]);
                s.at(1.42, &[Look(-1., 0.)]);
                s.at(1.84, &[Look(1., 0.)]);
                s.at(2.26, &[Look(0., -0.2), Show(Eyes::Flat)]);
                s.at(2.96, &[Sit]);
                s
            }
            Act::Startled => {
                let mut s = new(2.14, Eyes::Wide);
                s.at(
                    0.,
                    &[Show(Eyes::Wide), Jump(44.), Kick(Part::Tilt, -200.), Ticks],
                );
                s.at(0.52, &[Look(-1., 0.)]);
                s.at(0.82, &[Look(1., 0.)]);
                s.at(1.12, &[LookFree, Blink]);
                s.at(1.38, &[Show(Eyes::Flat)]);
                s
            }
            Act::Glances => {
                let mut s = new(0.62, Eyes::Happy);
                s.at(0., &[Kick(Part::Squash, -3.), Show(Eyes::Happy)]);
                s
            }
            Act::Points => {
                let mut s = new(0.86, Eyes::Open);
                // (At the question, wherever it is, and with nothing in it of an answer: which one, is the person's to say.)
                s.at(0., &[LookFree, Kick(Part::Squash, -3.), Blink]);
                s.at(0.4, &[Jump(6.)]);
                s
            }
            Act::CheersUp => {
                let mut s = new(0.7, Eyes::Open);
                s.at(
                    0.,
                    &[Look(0., 0.), Kick(Part::Squash, -3.), Go(Part::Bend, 0.1)],
                );
                s
            }
            Act::Mumbles => {
                let mut s = new(0.7, Eyes::Tired);
                s.at(0., &[Kick(Part::Tilt, 90.), Show(Eyes::Tired)]);
                s
            }
            Act::Springs(force) => {
                // Held down, and let go.
                let mut s = new(1.07, Eyes::Happy);
                let eyes = if force > 0.5 { Eyes::Happy } else { Eyes::Wide };
                s.at(
                    0.,
                    &[Go(Part::Squash, 1.), Jump(24. + 96. * force), Show(eyes)],
                );
                if force > 0.6 {
                    s.at(0., &[TurnOver(0.62)]);
                }
                s.at(0.62, &[Ticks]);
                s
            }
            Act::ComesUp { was_under } => {
                let mut s = new(if was_under { 1.5 } else { 0.3 }, Eyes::Open);
                s.at(0., &[Go(Part::Squash, 1.)]);
                if was_under {
                    s.at(0., &[Rise(-0.1, Feel::Quiet)]);
                    s.at(
                        0.5,
                        &[Rise(0.54, Feel::Quiet), Grip(1.), Go(Part::Tilt, 0.)],
                    );
                    s.at(0.5, &[Show(Eyes::Flat)]);
                }
                s.at(if was_under { 1.2 } else { 0. }, &[Settle, Blink]);
                s
            }
            Act::Lands { dizzy } => {
                let mut s = new(if dizzy { 2.18 } else { 0.71 }, Eyes::Happy);
                s.at(0., &[Rise(-0.05, Feel::Hop), Show(Eyes::Squeezed)]);
                s.at(0.15, &[Settle]);
                if dizzy {
                    s.at(0.15, &[Show(Eyes::Dizzy)]);
                    s.reels = Some((0.15, 1.65));
                    s.dizzy_until(1.65);
                } else {
                    s.at(0.15, &[Show(Eyes::Happy), Kick(Part::Squash, -5.)]);
                }
                s
            }
            Act::Reels => {
                let mut s = new(2.48, Eyes::Dizzy);
                s.at(0., &[Show(Eyes::Dizzy)]);
                s.reels = Some((0., 1.9));
                s.dizzy_until(1.9);
                s
            }
            Act::Stroked => {
                let mut s = new(f32::INFINITY, Eyes::Happy);
                s.at(0., &[Show(Eyes::Happy), Go(Part::Squash, 0.93)]);
                s
            }
            Act::Hello => {
                // First only his eyes and fingertips, a look round, and then up.
                let mut s = new(0., Eyes::Happy);
                s.at(0., &[Rise(0.54, Feel::Quiet), Grip(1.), Go(Part::Tilt, 0.)]);
                s.at(0.42, &[Look(-1., 0.)]);
                s.at(0.84, &[Look(1., 0.)]);
                s.at(1.3, &[Look(0., 0.), Blink]);
                s.at(1.56, &[Settle, Jump(16.)]);
                s.wave(1.89);
                s
            }
            Act::Fidgets(which) => match which % 3 {
                0 => {
                    let mut s = new(1.7, Eyes::Open);
                    s.at(0., &[Look(-1., 0.1), Show(Eyes::Flat)]);
                    s.at(0.7, &[Look(1., 0.1)]);
                    s.at(1.5, &[Show(Eyes::Open), Blink]);
                    s
                }
                1 => {
                    // He stretches.
                    let mut s = new(1.02, Eyes::Open);
                    s.at(0., &[Go(Part::Squash, 1.14), Show(Eyes::Squeezed)]);
                    s.at(
                        0.52,
                        &[
                            Go(Part::Squash, 1.),
                            Kick(Part::Tilt, 120.),
                            Show(Eyes::Open),
                        ],
                    );
                    s
                }
                _ => {
                    // A little dance.
                    let mut s = new(0.96, Eyes::Open);
                    for (time, tilt) in [(0., 5.), (0.24, -12.), (0.48, 4.), (0.72, -8.)] {
                        s.at(time, &[Go(Part::Tilt, tilt), Go(Part::Bend, -tilt / 60.)]);
                    }
                    s
                }
            },
            Act::Knocks => {
                let mut s = new(1.27, Eyes::Open);
                s.at(0., &[Look(0., -0.2)]);
                for time in [0.2, 0.39, 0.58] {
                    s.at(time, &[Knock]);
                }
                s.at(0.77, &[LookFree]);
                s
            }
            Act::Dozes => {
                // His eyes fall shut, once more open, and then he breathes a little.
                let mut s = new(6.16, Eyes::Shut);
                s.at(0., &[Show(Eyes::Tired), Go(Part::Bend, 0.1)]);
                s.at(0.7, &[Show(Eyes::Open)]);
                s.at(0.96, &[Show(Eyes::Tired)]);
                s.at(1.76, &[Settle, Z(Ink::Pen)]);
                s.at(2.66, &[Z(Ink::Red)]);
                for start in [1.76, 3.96] {
                    s.at(start, &[GoAs(Part::Squash, 1.035, Feel::Soft)]);
                    s.at(start + 0.9, &[GoAs(Part::Squash, 1., Feel::Soft)]);
                }
                s
            }
            Act::TurnsPage => {
                let mut s = new(0.64, Eyes::Open);
                s.at(0., &[Jump(10.), TurnOver(0.64)]);
                s.at(0.32, &[Set(Part::Words, 0.)]);
                s.at(0.45, &[GoAs(Part::Squash, 1., Feel::Quiet)]);
                if self.face.words {
                    s.at(0.64, &[Set(Part::Words, 1.)]);
                }
                s
            }
            Act::Sees => {
                let mut s = new(0.9, Eyes::Open);
                s.at(0., &[Look(-0.7, -0.9), Jump(8.), Show(Eyes::Wide)]);
                s.at(0.52, &[Nod]);
                s
            }
            Act::Agrees => {
                let mut s = new(0.65, Eyes::Happy);
                s.at(0., &[Go(Part::Mark, 0.), Show(Eyes::Happy), Nod]);
                s.at(0.23, &[Nod]);
                s
            }
            Act::Refuses => {
                let mut s = new(1.34, Eyes::Flat);
                s.at(0., &[Go(Part::Mark, 0.), Show(Eyes::Flat)]);
                s.shake(0., [0.75, -0.75, 0.5], 0.15);
                s.at(0.71, &[Go(Part::Squash, 1.12), Go(Part::Tilt, -13.)]);
                s.at(1.04, &[Go(Part::Squash, 0.94)]);
                s
            }
            Act::Finishes { big } => {
                let mut s = new(if big { 3.61 } else { 2.43 }, Eyes::Happy);
                s.at(
                    0.,
                    &[
                        Go(Part::Stamp, 0.),
                        Go(Part::Mark, 0.),
                        Rise(0.86, Feel::Hop),
                    ],
                );
                if big {
                    s.at(
                        0.,
                        &[
                            Go(Part::Tilt, -4.),
                            Go(Part::Squash, 0.62),
                            Show(Eyes::Squeezed),
                        ],
                    );
                    s.at(
                        0.26,
                        &[Go(Part::Squash, 1.), Show(Eyes::Happy), Jump(100.), Roll],
                    );
                    s.at(0.56, &[Confetti]);
                    s.at(
                        0.89,
                        &[GoAs(Part::Tilt, -4., Feel::Hop), Go(Part::Stamp, 1.), Ticks],
                    );
                    s.at(1.59, &[Jump(20.)]);
                    s.at(2.01, &[Jump(20.)]);
                } else {
                    s.at(0., &[Go(Part::Squash, 0.82), Show(Eyes::Happy)]);
                    s.at(0.11, &[Go(Part::Squash, 1.), Jump(38.), TurnOver(0.43)]);
                    s.at(0.53, &[Go(Part::Stamp, 1.), Ticks]);
                }
                s
            }
            Act::Fails => {
                let mut s = new(1.63, Eyes::Sad);
                s.at(
                    0.,
                    &[
                        Go(Part::Mark, 0.),
                        Go(Part::Bend, 0.),
                        Show(Eyes::Wide),
                        Kick(Part::Tilt, -260.),
                    ],
                );
                s.at(0.42, &[Blink]);
                s.at(
                    0.68,
                    &[Show(Eyes::Sad), Pose(Part::Bend), Go(Part::Tilt, 2.)],
                );
                s.at(1.33, &[Pose(Part::Mark)]);
                s
            }
            Act::Stops => {
                // He pulls up.
                let mut s = new(1.34, Eyes::Open);
                s.at(
                    0.,
                    &[
                        Look(0., 0.),
                        Show(Eyes::Wide),
                        Go(Part::Tilt, 17.),
                        Go(Part::Bend, -0.35),
                        Push(-160.),
                    ],
                );
                s.at(0.56, &[Go(Part::Tilt, -6.), Go(Part::Bend, 0.)]);
                s.at(0.78, &[Show(Eyes::Shut), Go(Part::Squash, 0.9)]);
                s.at(1.14, &[Go(Part::Squash, 1.), Show(Eyes::Open)]);
                s
            }
            Act::Back => {
                let mut s = new(0., Eyes::Happy);
                s.at(0., &[Show(Eyes::Wide), Jump(26.), Ticks]);
                s.at(0.46, &[Blink]);
                s.wave(0.66);
                s
            }
            Act::Filled => {
                let mut s = new(1.1, Eyes::Happy);
                s.at(0., &[Look(0., -1.), Show(Eyes::Wide)]);
                s.at(0.6, &[Show(Eyes::Happy), Jump(22.)]);
                s
            }
            Act::Swallows => {
                let mut s = new(1.1, Eyes::Happy);
                s.at(0., &[Show(Eyes::Squeezed), Go(Part::Squash, 0.7)]);
                s.at(0.15, &[Go(Part::Squash, 1.16)]);
                s.at(0.32, &[Go(Part::Squash, 1.)]);
                s.at(0.48, &[Show(Eyes::Happy), Nod]);
                s
            }
            Act::Wonders => {
                let mut s = new(1.3, Eyes::Puzzled);
                s.at(
                    0.,
                    &[Show(Eyes::Puzzled), Go(Part::Tilt, 9.), Look(-0.2, 0.9)],
                );
                s.at(0.9, &[Look(0., 0.)]);
                s
            }
        }
    }

    // What flies off him.

    fn head(&self) -> Point {
        self.point(0., 0.)
    }

    fn fly(&mut self, kind: Kind, ink: Ink, from: Point) {
        self.flecks.push(Fleck {
            kind,
            ink,
            from,
            scale: self.scale(),
            start: self.now,
        });
    }

    fn ticks(&mut self) {
        let (head, scale) = (self.head(), self.scale());
        for degrees in [-150f32, -115., -65., -30.] {
            let kind = Kind::Tick {
                angle: degrees.to_radians(),
                reach: 50. * scale..70. * scale,
            };
            self.fly(kind, Ink::Red, at(head.x, head.y + 14. * scale));
        }
    }

    fn streak(&mut self, way: f32) {
        let (foot, scale) = (self.foot(), self.scale());
        for (y, by, ink) in [
            (26., 46., Ink::Red),
            (48., 54., Ink::Pen),
            (70., 46., Ink::Red),
        ] {
            let kind = Kind::Dash {
                toward: -way,
                length: 30. * scale,
            };
            let from = at(foot.x - way * by * scale, foot.y - y * scale);
            // (Not over what he stands behind.)
            if self.is_out() || self.seat.is_some_and(|seat| from.y < seat.edge) {
                self.fly(kind, ink, from);
            }
        }
    }

    /// A number between the two (xorshift: which ones doesn't matter).
    fn between(&mut self, low: f32, high: f32) -> f32 {
        self.chance ^= self.chance << 13;
        self.chance ^= self.chance >> 17;
        self.chance ^= self.chance << 5;
        low + (high - low) * (self.chance >> 8) as f32 / (1u32 << 24) as f32
    }

    fn confetti(&mut self) {
        let (head, size) = (self.head(), self.scale().max(0.4));
        for index in 0..24u8 {
            let angle = self.between(-165., -15.).to_radians();
            let speed = self.between(260., 620.) * size;
            let kind = Kind::Paper {
                speed: at(speed * angle.cos(), speed * angle.sin()),
                turns: self.between(-9., 9.),
                start: self.between(0., 6.),
                side: (5. + f32::from(index % 5)) * size,
            };
            let ink = [Ink::Red, Ink::Paper, Ink::Pen][usize::from(index % 3)];
            self.fly(kind, ink, head);
        }
    }

    // A finger on him.

    /// How far he can go along the edge, from his place.
    fn range(&self) -> Option<(f32, f32)> {
        let seat = self.seat?;
        let room = WIDTH / 2. * seat.scale + 8.;
        // (He has a place where the edge is short.)
        Some((
            (seat.left + room - seat.x).min(0.),
            (seat.right - room - seat.x).max(0.),
        ))
    }

    /// The finger keeps still.
    fn hangs(&self) -> bool {
        self.trail.last().is_none_or(|t| self.now - t.0 > 0.25)
    }

    fn finger_speed(&self) -> Point {
        if self.hangs() {
            return at(0., 0.);
        }
        match (self.trail.first(), self.trail.last()) {
            (Some(first), Some(last)) if last.0 - first.0 > 0.008 => {
                let time = (self.now - first.0).max(0.016);
                at((last.1.x - first.1.x) / time, (last.1.y - first.1.y) / time)
            }
            _ => Point::default(),
        }
    }

    pub fn down(&mut self, point: Point) {
        let Some(seat) = self.seat else { return };
        (self.run, self.flip, self.gaze) = (None, None, None);
        self.body.set(Part::Turn, 0.);
        self.pointer = Some(point);
        self.trail = vec![(self.now, point)];
        self.touched = true;
        if self.is_out() {
            // Caught in the air.
            self.held.0 = self.card_under(point, seat.scale);
            return self.take_out(point);
        }
        self.press = Press {
            at: point,
            time: self.now,
            slide: self.slide.value,
            dip: self.dip.value + self.hop.0,
            asleep: self.touch == Touch::Sleeps,
            moved: false,
        };
        self.hop = (0., 0.);
        self.rub = Rub::default();
        self.grip_at = None;
        self.state = State::Pressed;
    }

    fn card_under(&self, point: Point, scale: f32) -> Point {
        let foot = self.foot();
        self.body.under(at(
            (point.x - foot.x) / scale,
            (point.y - foot.y) / scale + HEIGHT,
        ))
    }

    pub fn moved(&mut self, point: Point) {
        if !matches!(self.state, State::Pressed | State::Held) {
            return;
        }
        self.pointer = Some(point);
        let now = self.now;
        self.trail.push((now, point));
        self.trail.retain(|t| now - t.0 <= 0.09);
        let from = self.press.at;
        if (point.x - from.x).hypot(point.y - from.y) > 7. {
            self.press.moved = true;
        }
    }

    /// Out from behind the edge and into the hand.
    fn take_out(&mut self, point: Point) {
        self.place = self.foot();
        self.state = State::Held;
        let on = self.point(self.held.0.x, self.held.0.y);
        self.held.1 = at(on.x - point.x, on.y - point.y);
        for spring in [&mut self.slide, &mut self.dip, &mut self.grip] {
            spring.set(0.);
        }
        self.grip_at = None;
        let body = &mut self.body;
        body.show(Eyes::Wide);
        for part in [Part::Mark, Part::Stamp, Part::Cloud, Part::Ear] {
            body.go(part, 0.);
        }
        body.go_as(Part::Squash, 1., Feel::Squash);
        body.kick(Part::Squash, -4.);
        body.go_as(Part::Tilt, body.target(Part::Tilt), Feel::Swing);
        self.trail = vec![(self.now, point)];
    }

    fn step_press(&mut self, seat: &Seat) {
        let (Some(pointer), Some((low, high))) = (self.pointer, self.range()) else {
            return;
        };
        let (scale, press) = (seat.scale, self.press);
        if !press.moved {
            // Held down he gets smaller and smaller.
            let time = self.now - press.time;
            if time > 0.2 {
                let part = ((time - 0.2) / 1.1).min(1.);
                self.body.go(Part::Squash, 0.9 - 0.4 * part);
                if self.body.eyes != Eyes::Squeezed {
                    self.body.show(Eyes::Squeezed);
                }
                if !self.body.snaps {
                    self.body
                        .go(Part::Tilt, (self.now * 35.7).sin() * 1.6 * part);
                }
            }
            return;
        }
        let (dx, pull, slack) = (pointer.x - press.at.x, press.at.y - pointer.y, 46. * scale);
        let speed = self.finger_speed().x;
        self.slide.set((press.slide + dx).clamp(low, high));
        self.body
            .go(Part::Tilt, (speed / 26.).clamp(-24., 24.) - 2.);
        self.body.go(Part::Bend, (-speed / 1700.).clamp(-0.5, 0.5));
        let mut turns = self.rub.turns.len();
        if speed.abs() > 60. {
            turns = self.rub.goes(speed, f64::from(self.now), 1.4);
        }
        if pull > 0. {
            // He holds on, and gets longer.
            self.dip.set(press.dip - pull / 2.);
            self.body
                .go(Part::Squash, 1. + pull.min(slack) / slack * 0.24);
        } else {
            let deepest = self.up.value + 0.12 * HEIGHT * scale;
            self.dip.set((press.dip - pull).min(deepest));
            self.body.go(Part::Squash, 1.);
        }
        self.grip_at = (pull > 8.).then(|| self.grip_at.unwrap_or(self.foot().x));
        self.grip_to(if pull > 8. { 1. } else { 0. });
        let eyes = match pull {
            _ if turns > 2 => Eyes::Happy,
            pull if pull > 10. => Eyes::Squeezed,
            pull if pull < -24. => Eyes::Tired,
            _ => Eyes::Open,
        };
        if eyes != self.body.eyes {
            self.body.show(eyes);
        }
        self.body.look(at(dx / 60., -0.2));
        if pull > slack {
            let on = at(
                pointer.x,
                pointer.y.max(self.foot().y + (6. - HEIGHT) * scale),
            );
            self.held.0 = self.card_under(on, scale);
            if !self.body.snaps {
                self.ticks();
            }
            self.take_out(pointer);
        }
    }

    fn step_held(&mut self, time: f32) {
        let Some(pointer) = self.pointer else { return };
        let (speed, (on, off)) = (self.finger_speed(), self.held);
        // He hangs from the finger, whatever part of him it holds.
        let hangs = (-on.x).atan2(52. - on.y).to_degrees();
        let tilt = self.body.get(Part::Tilt);
        let round = ((tilt - hangs) / 360.).round() * 360.;
        let body = &mut self.body;
        body.go(Part::Tilt, hangs + round + (speed.x / 14.).clamp(-62., 62.));
        let way = if on.y < 52. { 1. } else { -1. };
        body.go(Part::Bend, (-speed.x / 1000.).clamp(-0.8, 0.8) * way);
        body.go(Part::Squash, 1. + (-speed.y / 6000.).clamp(-0.12, 0.16));
        body.look(at(speed.x / 300., speed.y / 300. + 0.35));
        let nears = (-time * 16.).exp();
        self.held.1 = at(off.x * nears, off.y * nears);
        let (card, scale) = (self.body.stand().at(on.x, on.y), self.scale());
        self.place = at(
            pointer.x + self.held.1.x - card.x * scale,
            pointer.y + self.held.1.y - (card.y - HEIGHT) * scale,
        );
    }

    /// The finger lets go.
    pub fn up(&mut self) {
        let Some(seat) = self.seat else { return };
        match self.state {
            State::Pressed => self.let_go(&seat),
            State::Held if self.body.snaps => self.sit(&seat, 0.),
            State::Held => self.throw(&seat),
            _ => {}
        }
    }

    fn throw(&mut self, seat: &Seat) {
        let v = self.finger_speed();
        let fast = v.x.hypot(v.y) > 750.;
        self.speed = at(v.x.clamp(-2300., 2300.), v.y.clamp(-2300., 2300.));
        (self.thrown, self.sway) = (fast, 0.);
        self.spin = if fast {
            (self.speed.x * 0.55).clamp(-900., 900.)
        } else {
            0.
        };
        if self.place.y > seat.edge - 2. && self.speed.y > -300. {
            // Let go under his edge: he jumps up behind it.
            let high = self.place.y - seat.edge + 44.;
            self.speed = at(self.speed.x * 0.4, -(2. * GRAVITY * high).sqrt());
            self.spin = 0.;
            self.state = State::Flies;
            self.body.show(Eyes::Squeezed);
        } else if fast {
            self.state = State::Flies;
            self.body.show(Eyes::Squeezed);
            if self.speed.x.abs() > 400. {
                self.streak(self.speed.x.signum());
            }
        } else {
            self.state = State::Sails;
            self.body.show(Eyes::Open);
            self.speed = at(self.speed.x * 0.4, self.speed.y.min(60.));
        }
        let tilt = self.body.get(Part::Tilt);
        self.body.set(Part::Tilt, tilt);
    }

    /// The press on him is over, and he is still behind his edge.
    fn let_go(&mut self, seat: &Seat) {
        let time = self.now - self.press.time;
        self.state = State::Sits;
        self.grip_to(0.);
        self.grip_at = None;
        if !self.press.moved {
            if time < 0.32 {
                self.tapped();
            } else {
                self.perform(Act::Springs(((time - 0.3) / 1.2).clamp(0., 1.)));
            }
            return;
        }
        let height = HEIGHT * seat.scale;
        let was_under = height - self.up.value + self.dip.value > 0.8 * height;
        if !self.body.snaps {
            self.slide.speed += self.finger_speed().x.clamp(-900., 900.) * 0.4;
        }
        if let Some((low, high)) = self.range() {
            self.slide_to(self.slide.value.clamp(low, high));
        }
        self.perform(Act::ComesUp { was_under });
    }

    fn tapped(&mut self) {
        let again = self.now - self.taps.1 < 1.5;
        self.taps = (if again { self.taps.0 % 5 + 1 } else { 1 }, self.now);
        let asleep = std::mem::take(&mut self.press.asleep);
        let act = match self.touch {
            _ if asleep => Act::Startled,
            Touch::Sleeps => Act::Startled,
            Touch::Rests => Act::Tapped(self.taps.0),
            Touch::Works => Act::Glances,
            Touch::Asks => Act::Points,
            Touch::Stuck => Act::CheersUp,
            Touch::Away => Act::Mumbles,
        };
        self.perform(act);
    }

    // In the air.

    fn step_flight(&mut self, time: f32, seat: &Seat) {
        let (scale, was) = (seat.scale, self.place.y);
        let (half, tilt) = (44. * scale, self.body.get(Part::Tilt));
        if self.state == State::Flies {
            self.speed.y += GRAVITY * time;
            self.body.set(Part::Tilt, tilt + self.spin * time);
            self.body
                .go(Part::Bend, (self.speed.x / 2600.).clamp(-0.4, 0.4));
            let slow = self.speed.y > 120. && self.speed.x.abs() < 460.;
            if self.thrown && slow && was < seat.edge - 60. * scale {
                self.state = State::Sails;
                self.body.show(Eyes::Open);
            }
        } else {
            // A sheet of paper: from side to side on its way down.
            self.sway += time * 5.2;
            let (sin, cos) = self.sway.sin_cos();
            self.speed.x += (cos * 210. - self.speed.x) * (time * 4.).min(1.);
            self.speed.y += (150. + 70. * sin.abs() - self.speed.y) * (time * 6.).min(1.);
            let round = (tilt / 360.).round() * 360.;
            self.body.go_as(Part::Tilt, round + cos * 24., Feel::Swing);
            self.body.go(Part::Bend, -cos * 0.5);
            self.body.look(at(cos, 0.6));
        }
        self.place.x += self.speed.x * time;
        self.place.y += self.speed.y * time;
        for (wall, way) in [(seat.field.0 + half, 1.), (seat.field.1 - half, -1.)] {
            if (self.place.x - wall) * way >= 0. {
                continue;
            }
            self.place.x = wall;
            self.speed.x = way * self.speed.x.abs() * 0.62;
            self.spin *= -0.7;
            if self.state != State::Flies {
                continue;
            }
            self.body.kick(Part::Squash, -8.);
            for (y, degrees) in [(48., -20f32), (40., 25.)] {
                let angle = degrees.to_radians();
                let kind = Kind::Tick {
                    angle: if way > 0. { angle } else { PI - angle },
                    reach: 8. * scale..30. * scale,
                };
                let from = at(wall - way * (half - 6.), self.place.y - y * scale);
                self.fly(kind, Ink::Red, from);
            }
        }
        let top = seat.top + 92. * scale;
        if self.place.y < top && self.speed.y < 0. {
            self.place.y = top;
            self.speed.y *= -0.4;
            self.body.kick(Part::Squash, -6.);
        }
        if self.speed.y <= 0. {
            return;
        }
        if was <= seat.edge && self.place.y >= seat.edge {
            self.sit(seat, self.speed.y);
        } else if was > seat.edge {
            self.speed.y = -(2. * GRAVITY * (was - seat.edge + 40.)).sqrt();
        }
    }

    /// Behind the edge again, where he came down. There he stays.
    fn sit(&mut self, seat: &Seat, down: f32) {
        let dizzy = std::mem::take(&mut self.thrown);
        self.slide.set(self.place.x - seat.x);
        self.dip.set(self.place.y - self.rest_foot(seat));
        self.state = State::Sits;
        self.touched = true;
        let tilt = self.body.get(Part::Tilt).to_radians();
        self.body.set(Part::Tilt, half_turn(tilt).to_degrees());
        if let Some((low, high)) = self.range() {
            self.slide_to(self.slide.value.clamp(low, high));
        }
        self.settle();
        if !self.body.snaps {
            self.dip.speed = down;
            self.perform(Act::Lands { dizzy });
        }
    }

    // A pointer near him.

    /// None: it is gone. `time`: when that was, in seconds (his own clock stands still with him).
    pub fn pointer(&mut self, point: Option<Point>, time: f64) {
        let Some(point) = point else {
            if !matches!(self.state, State::Pressed | State::Held) {
                self.pointer = None;
            }
            (self.circle, self.hovered) = (None, false);
            return;
        };
        if self.state != State::Sits {
            return;
        }
        self.pointer = Some(point);
        if self.body.snaps || self.seat.is_none() {
            return;
        }
        let (foot, scale) = (self.foot(), self.scale());
        let from = at(point.x - foot.x, point.y - (foot.y - 55. * scale));
        let (far, angle) = (from.x.hypot(from.y), from.y.atan2(from.x));
        let (on, last) = (self.is_on(point), self.circle);
        if on && !self.hovered && self.run.is_none() {
            self.dip.speed -= 90. * scale;
            self.blink();
        }
        self.hovered = on;
        let free = matches!(self.touch, Touch::Rests | Touch::Sleeps);
        // Stroked, he likes it.
        if let Some(last) = last.filter(|_| on) {
            let by = point.x - last.at.x;
            let turns = if by.abs() > 0.6 {
                self.strokes.goes(by, time, 1.5)
            } else {
                0
            };
            if self.act() == Some(Act::Stroked) {
                self.stroked = self.now;
            } else if turns >= 3 && free && self.act().is_none_or(Act::yields) {
                self.strokes = Rub::default();
                self.stroked = self.now;
                self.perform(Act::Stroked);
            }
        }
        // Circled, he gets dizzy.
        let mut round = last.map_or(0., |last| last.round);
        if let Some(last) = last {
            let by = half_turn(angle - last.angle);
            let goes = time - last.time < 0.26 && far < 210. * scale + 60. && far > 24. * scale;
            round = if !goes {
                0.
            } else if by * round < 0. && by.abs() > 0.02 {
                by
            } else {
                round + by
            };
        }
        if round.abs() > 2.5 * TAU && free && self.run.is_none() {
            round = 0.;
            self.perform(Act::Reels);
        }
        self.circle = Some(Circle {
            at: point,
            angle,
            time,
            round,
        });
    }
}

#[cfg(test)]
#[path = "play_tests.rs"]
mod tests;
