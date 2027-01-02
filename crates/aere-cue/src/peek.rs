//! Cue on the sidebar's button: he looks over a short line and shows what all agents together do. Resting, his eyes show over it; under the
//! pointer he comes up and looks at it; pressed he ducks. While agents work a red pen runs along the line and his eyes go with it. When one
//! waits for the person he is up with a red "!", and knocks once. When one is done he is happy for a moment.

use crate::body::{Eyes, Face, Feel, Mark, Point, Spring, at};
use crate::perch::Seen;
use crate::play::{Act, Play, Seat};
use std::f64::consts::TAU;

/// What all agents together do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Agents {
    #[default]
    Rest,
    Work,
    /// At least one waits for the person.
    Ask,
}

/// He is happy for so long (seconds).
const HAPPY: f64 = 2.4;
/// How much of him shows over the line (points).
const RESTS: f32 = 16.6;
const RAISED: f32 = 20.4;
const DUCKED: f32 = 12.5;
const STANDS: f32 = 21.5;

#[derive(Debug)]
pub struct Peek {
    pub(crate) play: Play,
    agents: Agents,
    hovered: bool,
    pressed: bool,
    happy_until: Option<f64>,
    /// How much of the pen is to be seen (0 to 1).
    pen: Spring,
}

impl Default for Peek {
    fn default() -> Self {
        let mut play = Play::default();
        play.sit_at(Some(Seat {
            x: 17.,
            edge: 24.2,
            left: 4.,
            right: 30.,
            scale: 0.265,
            top: 0.,
            field: (0., Self::WIDTH),
        }));
        let mut peek = Peek {
            play,
            agents: Agents::Rest,
            hovered: false,
            pressed: false,
            happy_until: None,
            pen: Spring::new(0., Feel::Quiet),
        };
        // (He is there when the window opens, and doesn't come up first.)
        peek.play.reduce(true);
        peek.pose();
        peek.play.reduce(false);
        peek
    }
}

impl Peek {
    /// What he is drawn in.
    pub const WIDTH: f32 = 34.;
    pub const HEIGHT: f32 = 28.;
    /// Along the line and back (seconds).
    pub const PEN: f64 = 3.9;

    /// True: that is something else than before.
    pub fn tell(&mut self, agents: Agents) -> bool {
        let is_new = self.agents != agents;
        if is_new {
            self.agents = agents;
            self.pose();
            if agents == Agents::Ask {
                self.play.perform(Act::Knocks);
            }
        }
        is_new
    }

    /// An agent finished what it was asked.
    pub fn finished(&mut self, now: f64) {
        self.happy_until = Some(now + HAPPY);
        self.pose();
        if !self.pressed && self.agents != Agents::Ask {
            self.play.perform(Act::Finishes { big: false });
        }
    }

    /// Where the pointer is on him, if it is.
    pub fn pointer(&mut self, to: Option<Point>) {
        let hovered = to.is_some();
        if self.hovered != hovered {
            self.hovered = hovered;
            self.pose();
            if hovered {
                self.play.blink();
            }
        }
        if let Some(to) = to.filter(|_| !self.play.is_reduced()) {
            self.play.look(self.play.toward(to), 0.);
        }
    }

    pub fn press(&mut self, on: bool) {
        if self.pressed != on {
            self.pressed = on;
            self.pose();
        }
    }

    pub fn reduce(&mut self, on: bool) {
        self.play.reduce(on);
    }

    fn pose(&mut self) {
        let (works, asks) = (self.agents == Agents::Work, self.agents == Agents::Ask);
        let done = self.happy_until.is_some() && !asks;
        let up = asks || done;
        self.play.rise(Some(match (self.pressed, self.hovered) {
            (true, _) => DUCKED,
            (_, true) if up => STANDS + 1.2,
            _ if up => STANDS,
            (_, hovered) if hovered || works => RAISED,
            _ => RESTS,
        }));
        self.play.show(Face {
            eyes: if done { Eyes::Happy } else { Eyes::Open },
            tilt: match (self.pressed, self.hovered) {
                (true, _) => 0.,
                _ if up || works => -2.,
                (_, true) => 4.,
                _ => -6.,
            },
            squash: if self.pressed { 0.78 } else { 1. },
            stamped: done,
            mark: asks.then_some(Mark::Bang),
            ..Face::default()
        });
        let shown = if works { 1. } else { 0. };
        match self.play.is_reduced() {
            true => self.pen.set(shown),
            false => self.pen.target = shown,
        }
        // His eyes go with the pen, or with the pointer while it is over him.
        if self.follows() {
            self.play.look(at(0., 0.85), 0.);
        } else if !self.hovered {
            self.play.look(at(0., 0.), 0.);
        }
    }

    fn follows(&self) -> bool {
        self.agents == Agents::Work && !self.hovered && self.happy_until.is_none()
    }

    pub fn step(&mut self, seconds: f32, now: f64) {
        if self.happy_until.is_some_and(|end| now >= end) {
            self.happy_until = None;
            self.pose();
        }
        self.play.step(seconds);
        self.pen.step(seconds);
    }

    /// When he does something by himself next.
    pub fn next(&self) -> Option<f64> {
        self.happy_until
    }

    /// Something of him moves until it is at rest.
    pub fn moves(&self) -> bool {
        !self.play.is_still() || !self.pen.is_still()
    }

    /// True while the pointer is hovering or pressing the button.
    pub fn is_interactive(&self) -> bool {
        self.hovered || self.pressed
    }

    /// True when the button is in its plain, stationary working loop (not moving,
    /// not interactive, and not showing a temporary completion pose), so `draw_peek`
    /// depends only on `Inks` and the `PEN` cycle phase.
    pub fn is_steady_loop(&self) -> bool {
        self.loops()
            && !self.moves()
            && !self.hovered
            && !self.pressed
            && self.happy_until.is_none()
    }

    /// Snaps to the current static status pose without advancing acts or clocks.
    pub fn snap_static(&mut self) {
        self.pose();
        self.play.snap_static();
        self.pen.set(self.pen.target);
    }

    /// The pen runs for as long as an agent works: a slow clock will do.
    pub fn loops(&self) -> bool {
        self.agents == Agents::Work && !self.play.is_reduced()
    }

    /// What goes on by itself.
    pub(crate) fn seen(&self, now: f64) -> Seen {
        let wave = match self.loops() && self.follows() && self.play.act().is_none() {
            true => 0.95 * (now / Self::PEN * TAU).sin() as f32,
            false => 0.,
        };
        Seen {
            eyes: at(wave, 0.),
            ..Seen::STILL
        }
    }

    /// From where to where on the line the pen is, and how much of it shows.
    pub(crate) fn pen(&self, now: f64) -> Option<([f32; 2], f32)> {
        let cover = self.pen.value.clamp(0., 1.);
        if cover < 0.01 {
            return None;
        }
        // Its tail is where it was a moment ago.
        let time = now / Self::PEN * TAU;
        let (tip, tail) = match self.play.is_reduced() {
            true => (0.55, -0.2),
            false => (time.sin() as f32, (time - 0.75).sin() as f32),
        };
        let on = |wave: f32| (17. + 11.5 * wave).clamp(4., 30.);
        let more = 0.02 * 26.;
        let from = (on(tip.min(tail)) - more).max(4.);
        Some(([from, (on(tip.max(tail)) + more).min(30.)], cover))
    }

    /// What he shows, and how much of him (points over the line).
    pub fn shows(&self) -> (&Face, f32) {
        (self.play.face(), self.play.rises_to())
    }
}

#[cfg(test)]
#[path = "peek_tests.rs"]
mod tests;
