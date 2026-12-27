use super::*;

const EDGE: f32 = 190.;
const UP: f32 = 54.;

fn seat() -> Seat {
    Seat {
        x: 100.,
        edge: EDGE,
        left: 0.,
        right: 300.,
        scale: 0.9,
        top: 0.,
        field: (0., 300.),
    }
}

fn cue(touch: Touch, face: Face, reduced: bool) -> Play {
    let mut play = Play::default();
    play.reduce(reduced);
    play.sit_at(Some(seat()));
    play.touch = touch;
    play.show(face);
    play.rise(Some(UP));
    play.up.set(UP);
    play.body.arrive();
    play
}

fn rested() -> Play {
    cue(Touch::Rests, Face::default(), false)
}

fn run(play: &mut Play, seconds: f32, mut each: impl FnMut(&mut Play, f32)) {
    for frame in 0..(seconds * 60.) as u32 {
        each(play, frame as f32);
        play.step(1. / 60.);
    }
}

/// The clock has to stop: he costs nothing while he stands still.
fn rests(play: &mut Play, within: f32, what: &str) {
    let mut time = 0.;
    while !play.is_still() && time < within {
        play.step(1. / 60.);
        time += 1. / 60.;
    }
    assert!(play.is_still(), "{what} still moves: {play:?}");
    let face = *play.face();
    for (part, to) in [
        (Part::Tilt, face.tilt),
        (Part::Bend, face.bend),
        (Part::Squash, 1.),
        (Part::Turn, 0.),
    ] {
        let is = play.body.get(part);
        assert!((is - to).abs() < 0.01, "{what}: {part:?} is {is}, not {to}");
    }
    assert_eq!(play.body.eyes, face.eyes, "{what}");
    assert!(
        (play.foot().y - (EDGE - UP + HEIGHT * 0.9)).abs() < 0.01,
        "{what}"
    );
    assert!(play.fingers().is_none(), "{what}");
}

#[test]
fn in_a_hand_that_keeps_still_he_is_still() {
    let mut play = rested();
    let from = at(100., EDGE - 20.);
    play.down(from);
    run(&mut play, 0.6, |play, frame| {
        play.moved(at(from.x - frame, from.y - frame * 3.));
    });
    assert_eq!(play.state(), State::Held);
    assert!(!play.is_still());
    run(&mut play, 4., |_, _| {});
    assert!(play.is_still(), "{play:?}");
    play.moved(at(40., 80.));
    assert!(!play.is_still());
}

/// Days of standing in the same window: his clock mustn't come to where a step is too small for it.
#[test]
fn his_clock_begins_again() {
    let mut play = rested();
    play.now = 3_601.;
    play.perform(Act::Knocks);
    rests(&mut play, 9., "after an hour");
    play.step(1. / 60.);
    assert!(play.now < 1.);
}

fn acts() -> Vec<Act> {
    let mut acts: Vec<Act> = (1..=5).map(Act::Tapped).collect();
    acts.extend((0..3).map(Act::Fidgets));
    acts.extend([
        Act::Startled,
        Act::Glances,
        Act::Points,
        Act::CheersUp,
        Act::Mumbles,
        Act::Springs(0.2),
        Act::Springs(1.),
        Act::ComesUp { was_under: false },
        Act::ComesUp { was_under: true },
        Act::Lands { dizzy: false },
        Act::Lands { dizzy: true },
        Act::Reels,
        Act::Stroked,
        Act::Hello,
        Act::Knocks,
        Act::Dozes,
        Act::TurnsPage,
        Act::Sees,
        Act::Agrees,
        Act::Refuses,
        Act::Finishes { big: false },
        Act::Finishes { big: true },
        Act::Fails,
        Act::Stops,
        Act::Back,
        Act::Filled,
        Act::Swallows,
        Act::Wonders,
    ]);
    acts
}

#[test]
fn every_act_ends_where_it_began() {
    let face = Face {
        eyes: Eyes::Happy,
        tilt: 3.,
        bend: 0.1,
        stamped: true,
        ..Face::default()
    };
    for act in acts() {
        let mut play = cue(Touch::Rests, face, false);
        assert!(play.perform(act), "{act:?}");
        assert!(!play.is_still(), "{act:?}: the clock has to run");
        let what = format!("{act:?}");
        rests(&mut play, 9., &what);
        assert!((play.body.get(Part::Stamp) - 1.).abs() < 0.01, "{act:?}");
        if act != Act::Tapped(4) {
            assert!((play.foot().x - 100.).abs() < 0.01, "{act:?}");
        }
    }
}

#[test]
fn with_less_motion_an_act_is_one_pose_for_a_moment() {
    for act in acts() {
        let mut play = cue(Touch::Rests, Face::default(), true);
        assert!(play.perform(act), "{act:?}");
        let (tilt, foot) = (play.body.get(Part::Tilt), play.foot());
        run(&mut play, 0.5, |_, _| {});
        assert_eq!(play.body.get(Part::Tilt), tilt, "{act:?} moves");
        assert_eq!(play.foot(), foot, "{act:?} moves");
        assert!(play.flecks.is_empty(), "{act:?}");
        rests(&mut play, 2., &format!("{act:?}"));
    }
}

#[test]
fn with_less_motion_he_stands_still_while_held_down() {
    let mut play = cue(Touch::Rests, Face::default(), true);
    play.down(at(100., 170.));
    run(&mut play, 1., |_, _| {});
    let tilt = play.body.get(Part::Tilt);
    run(&mut play, 0.1, |play, _| {
        assert_eq!(play.body.get(Part::Tilt), tilt)
    });
    play.up();
    rests(&mut play, 9., "held down");
}

#[test]
fn what_is_new_goes_before_a_fidget_but_not_before_an_answer() {
    let mut play = rested();
    play.perform(Act::Fidgets(1));
    play.show(Face {
        tilt: 3.,
        ..Face::default()
    });
    assert_eq!(play.act(), None);
    play.perform(Act::Refuses);
    play.show(Face {
        tilt: -1.,
        ..Face::default()
    });
    assert_eq!(
        play.act(),
        Some(Act::Refuses),
        "he shakes his head to the end"
    );
    rests(&mut play, 9., "refused");
}

fn tap(play: &mut Play) {
    play.down(at(100., 150.));
    run(play, 0.08, |_, _| {});
    play.up();
}

#[test]
fn taps_go_on_from_one_to_the_next() {
    let mut play = rested();
    for count in 1..=5 {
        tap(&mut play);
        assert_eq!(play.act(), Some(Act::Tapped(count)));
        run(&mut play, 0.3, |_, _| {});
    }
    rests(&mut play, 9., "tapped");
    assert!(play.take_touched());
    run(&mut play, 2., |_, _| {});
    tap(&mut play);
    assert_eq!(
        play.act(),
        Some(Act::Tapped(1)),
        "a while later he begins again"
    );
}

#[test]
fn a_tap_means_what_goes_on() {
    for (touch, act) in [
        (Touch::Sleeps, Act::Startled),
        (Touch::Works, Act::Glances),
        (Touch::Asks, Act::Points),
        (Touch::Stuck, Act::CheersUp),
        (Touch::Away, Act::Mumbles),
    ] {
        let mut play = cue(touch, Face::default(), false);
        tap(&mut play);
        assert_eq!(play.act(), Some(act));
        rests(&mut play, 9., "tapped");
    }
}

#[test]
fn held_down_he_springs_up() {
    let mut play = rested();
    play.down(at(100., 150.));
    run(&mut play, 1.5, |_, _| {});
    assert!(play.body.get(Part::Squash) < 0.6);
    play.up();
    assert!(matches!(play.act(), Some(Act::Springs(force)) if force > 0.95));
    rests(&mut play, 9., "sprung");
}

#[test]
fn pulled_out_and_let_go_he_sails_back_and_stays_there() {
    let mut play = rested();
    play.down(at(100., 150.));
    run(&mut play, 1.2, |play, frame| {
        play.moved(at(
            100. + (frame * 2.).min(90.),
            150. - (frame * 2.).min(100.),
        ));
    });
    assert_eq!(play.state(), State::Held);
    assert!(play.fingers().is_none());
    play.up();
    assert_eq!(play.state(), State::Sails);
    rests(&mut play, 9., "let go");
    assert!(play.foot().x > 120., "where he came down");
    play.recall();
    assert_eq!(play.foot().x, 100.);
}

#[test]
fn thrown_he_stays_on_the_page_and_comes_back_dizzy() {
    let mut play = rested();
    play.down(at(100., 150.));
    run(&mut play, 0.6, |play, frame| {
        play.moved(at(100., 150. - frame * 3.))
    });
    run(&mut play, 0.1, |play, frame| {
        play.moved(at(100. + frame * 26., 45. - frame * 8.));
    });
    play.up();
    assert_eq!(play.state(), State::Flies);
    let mut dizzy = false;
    run(&mut play, 8., |play, _| {
        assert!((-1. ..301.).contains(&play.foot().x), "{:?}", play.foot());
        dizzy |= play.body.eyes == Eyes::Dizzy;
    });
    assert!(dizzy);
    rests(&mut play, 9., "thrown");
}

#[test]
fn caught_in_the_air() {
    let mut play = rested();
    play.down(at(100., 150.));
    run(&mut play, 0.8, |play, frame| {
        play.moved(at(100., 150. - (frame * 3.).min(120.)));
    });
    play.up();
    run(&mut play, 0.1, |_, _| {});
    assert!(play.is_out());
    let middle = at(play.foot().x, play.foot().y - 45.);
    assert!(play.is_on(middle));
    play.down(middle);
    assert_eq!(play.state(), State::Held);
    play.recall();
    assert!(play.is_still());
}

#[test]
fn pushed_under_the_edge_he_looks_whether_you_are_still_there() {
    let mut play = rested();
    play.down(at(100., 150.));
    run(&mut play, 0.5, |play, frame| {
        play.moved(at(100., 150. + (frame * 4.).min(70.)));
    });
    play.up();
    assert_eq!(play.act(), Some(Act::ComesUp { was_under: true }));
    rests(&mut play, 9., "pushed under");
}

fn stroke(play: &mut Play) {
    run(play, 1., |play, frame| {
        let point = at(100. + 30. * (frame / 5.).sin(), 150.);
        play.pointer(Some(point), f64::from(frame) / 60.);
    });
}

#[test]
fn stroked_and_circled() {
    let mut play = rested();
    stroke(&mut play);
    assert_eq!(play.act(), Some(Act::Stroked));
    play.pointer(None, 1.);
    rests(&mut play, 9., "stroked");
    run(&mut play, 2., |play, frame| {
        let (sin, cos) = (frame / 110. * 6.6 * PI).sin_cos();
        let point = at(100. + 70. * cos, 140. + 60. * sin);
        play.pointer(Some(point), 10. + f64::from(frame) / 60.);
    });
    assert_eq!(play.act(), Some(Act::Reels));
    play.pointer(None, 12.);
    rests(&mut play, 9., "circled");

    let mut busy = cue(Touch::Asks, Face::default(), false);
    stroke(&mut busy);
    assert_eq!(busy.act(), None, "not while he asks something");
}

#[test]
fn an_edge_that_gets_shorter_takes_him_along() {
    let mut play = rested();
    play.slide.set(120.);
    play.sit_at(Some(Seat {
        right: 200.,
        field: (0., 200.),
        ..seat()
    }));
    rests(&mut play, 9., "moved up");
    assert!(
        play.foot().x + WIDTH / 2. * 0.9 <= 200.,
        "{:?}",
        play.foot()
    );
}

#[test]
fn he_looks_at_no_answer_by_himself() {
    for act in [Act::Points, Act::Knocks] {
        let mut play = rested();
        play.perform(act);
        run(&mut play, 2., |play, _| {
            assert!(play.gaze.is_none_or(|to| to.x == 0.), "{act:?}")
        });
    }
}
