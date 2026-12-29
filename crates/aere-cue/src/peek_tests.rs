use super::*;
use crate::body::Part;
use crate::picture::{Inks, Picture, draw_peek};

const INKS: Inks = Inks {
    ink: [0.08, 0.08, 0.08],
    paper: [1., 1., 0.98],
    red: [0.8, 0.13, 0.13],
    pixels: 2.,
};

/// Him, and a clock.
struct Button {
    peek: Peek,
    now: f64,
}

impl Button {
    fn new() -> Self {
        Button {
            peek: Peek::default(),
            now: 0.,
        }
    }

    /// For so many seconds.
    fn run(&mut self, seconds: f64) -> &mut Self {
        for _ in 0..(seconds * 60.).round() as usize {
            self.now += 1. / 60.;
            self.peek.step(1. / 60., self.now);
        }
        self
    }

    fn up(&self) -> f32 {
        self.peek.shows().1
    }

    fn picture(&self) -> Picture {
        draw_peek(&self.peek, &INKS, self.now).unwrap()
    }

    /// The columns (points) that have red on the line.
    fn red(&self) -> Vec<f32> {
        let picture = self.picture();
        let row = (24.6 * INKS.pixels) as i32 - picture.y;
        let row = &picture.bgra[(row as u32 * picture.width * 4) as usize..]
            [..picture.width as usize * 4];
        (row.as_chunks::<4>().0.iter().enumerate())
            .filter(|(_, [b, g, r, a])| *a > 200 && *r > 150 && *b < 90 && *g < 90)
            .map(|(x, _)| (x as i32 + picture.x) as f32 / INKS.pixels)
            .collect()
    }
}

#[test]
fn he_rests_and_nothing_goes_on() {
    let button = Button::new();
    assert!(!button.peek.moves() && !button.peek.loops());
    assert_eq!(button.peek.next(), None);
    assert_eq!(button.up(), RESTS);
    assert_eq!(button.peek.shows().0.tilt, -6.);
    assert_eq!(button.red(), []);
}

#[test]
fn he_comes_up_to_the_pointer_and_ducks_under_a_press() {
    let mut button = Button::new();
    button.peek.pointer(Some(at(30., 4.)));
    assert_eq!(button.up(), RAISED);
    button.run(1.);
    assert!(
        button.peek.play.body.get(Part::LookX) > 0.2,
        "he looks there"
    );
    button.peek.press(true);
    assert_eq!((button.up(), button.peek.shows().0.squash), (DUCKED, 0.78));
    button.peek.press(false);
    button.peek.pointer(None);
    assert_eq!(button.up(), RESTS);
    button.run(4.);
    assert!(!button.peek.moves(), "at rest again");
    assert_eq!(button.peek.play.body.get(Part::LookX), 0.);
}

#[test]
fn while_agents_work_the_pen_runs_along_the_line_and_back() {
    let mut button = Button::new();
    button.peek.tell(Agents::Work);
    button.run(2.);
    assert_eq!(button.up(), RAISED);
    assert!(button.peek.loops() && !button.peek.moves(), "only the pen");
    let (mut least, mut most) = (f32::MAX, 0f32);
    for _ in 0..40 {
        let red = button.run(0.1).red();
        assert!(!red.is_empty());
        (least, most) = (least.min(red[0]), most.max(*red.last().unwrap()));
    }
    assert!(least < 8. && most > 26., "{least} to {most}");
    button.peek.tell(Agents::Rest);
    button.run(4.);
    assert!(!button.peek.moves() && !button.peek.loops());
    assert_eq!(button.red(), []);
}

#[test]
fn he_knocks_once_when_one_waits() {
    let mut button = Button::new();
    button.peek.tell(Agents::Work);
    button.peek.tell(Agents::Ask);
    assert_eq!(button.peek.play.act(), Some(Act::Knocks));
    assert_eq!(button.up(), STANDS);
    assert_eq!(button.peek.shows().0.mark, Some(Mark::Bang));
    button.run(4.);
    button.peek.tell(Agents::Ask);
    assert_eq!(button.peek.play.act(), None, "told the same again");
    assert!(!button.peek.moves());
    // Something else that is done doesn't take the mark away.
    button.peek.finished(button.now);
    assert_eq!(button.peek.play.act(), None);
    assert!(button.peek.shows().0.mark.is_some() && !button.peek.shows().0.stamped);
}

#[test]
fn done_makes_him_happy_for_a_moment() {
    let mut button = Button::new();
    button.peek.tell(Agents::Work);
    button.run(1.);
    button.peek.tell(Agents::Rest);
    button.peek.finished(button.now);
    assert_eq!(button.peek.play.act(), Some(Act::Finishes { big: false }));
    let face = button.peek.shows().0;
    assert!(face.stamped && face.eyes == Eyes::Happy);
    assert_eq!(button.peek.next(), Some(button.now + HAPPY));
    button.run(6.);
    assert!(!button.peek.shows().0.stamped);
    assert_eq!((button.up(), button.peek.next()), (RESTS, None));
    assert!(!button.peek.moves());
}

#[test]
fn with_less_motion_nothing_runs() {
    let mut button = Button::new();
    button.peek.reduce(true);
    button.peek.tell(Agents::Work);
    assert!(!button.peek.moves() && !button.peek.loops());
    let red = button.red();
    assert!(!red.is_empty());
    button.run(1.);
    assert_eq!(button.red(), red, "the pen lies still");
}

#[test]
fn he_stays_in_his_box() {
    let mut button = Button::new();
    button.peek.tell(Agents::Ask);
    button.peek.pointer(Some(at(20., 10.)));
    button.peek.finished(button.now);
    for _ in 0..80 {
        let picture = button.run(0.05).picture();
        assert!(picture.x >= 0 && picture.y >= 0);
        assert!(picture.x + picture.width as i32 <= (Peek::WIDTH * INKS.pixels) as i32);
        assert!(picture.y + picture.height as i32 <= (Peek::HEIGHT * INKS.pixels) as i32);
    }
}
