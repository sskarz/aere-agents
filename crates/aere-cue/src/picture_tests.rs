use super::*;
use crate::perch::{Job, News};
use crate::play::{Act, Seat};

const SEAT: Seat = Seat {
    x: 200.,
    edge: 150.,
    left: 0.,
    right: 260.,
    scale: 0.66,
    top: 0.,
    field: (0., 260.),
};

fn inks(pixels: f32) -> Inks {
    Inks {
        ink: [0.08, 0.08, 0.08],
        paper: [1., 1., 0.98],
        red: [0.8, 0.13, 0.13],
        pixels,
    }
}

fn perch(job: Job) -> Perch {
    let mut perch = Perch::new(true);
    let news = News {
        chat: "a".into(),
        job,
        ..News::default()
    };
    perch.tell(&news, 0.);
    perch.sit_at(Some(SEAT), false, 0.);
    for _ in 0..90 {
        perch.step(1. / 60., 1.);
    }
    perch
}

fn pixel(picture: &Picture, x: f32, y: f32, pixels: f32) -> [u8; 4] {
    let (x, y) = (
        (x * pixels) as i32 - picture.x,
        (y * pixels) as i32 - picture.y,
    );
    let at = (y as usize * picture.width as usize + x as usize) * 4;
    picture.bgra[at..at + 4].try_into().expect("four")
}

#[test]
fn he_is_small_and_ends_at_the_edge() {
    for pixels in [1., 1.25, 1.5, 2.] {
        let picture = draw(&perch(Job::Rest), &inks(pixels), 1.).expect("he is there");
        assert_eq!(
            picture.bgra.len() as u32,
            picture.width * picture.height * 4
        );
        let bottom = picture.y + picture.height as i32;
        assert!(bottom <= (150. * pixels).round() as i32);
        assert!(picture.width as f32 <= 80. * pixels, "{}", picture.width);
        assert!(picture.height as f32 <= 60. * pixels, "{}", picture.height);
        // His paper, over the edge: covered, and in its own colour (blue first).
        let [b, g, r, a] = pixel(&picture, 200., 144., pixels);
        assert_eq!((r, g, b, a), (255, 255, 250, 255), "at {pixels}");
    }
}

#[test]
fn his_shadow_lies_still_while_he_moves() {
    // Every square of it is on the same squares of the screen, whatever the picture's own corner is.
    let mut perch = perch(Job::Rest);
    let (mut corners, mut on) = (std::collections::HashSet::new(), [0, 0]);
    let side = (CHECK * 2.).round() as i32;
    perch.play.perform(Act::Tapped(2));
    for _ in 0..40 {
        perch.step(1. / 60., 1.);
        let picture = draw(&perch, &inks(2.), 1.).expect("he is there");
        corners.insert((picture.x, picture.y));
        // The last inked pixel of a row is in the shadow at his right.
        let row = picture.width as usize * 4;
        for (y, row) in picture.bgra.chunks(row).enumerate().skip(30) {
            let inked = row.chunks(4).rposition(|pixel| pixel[3] == 255);
            let x = picture.x + inked.expect("he is in every row") as i32;
            on[((x / side + (picture.y + y as i32) / side) % 2) as usize] += 1;
        }
    }
    assert!(corners.len() > 1, "he didn't move");
    let [one, other] = on;
    assert!(one.min(other) * 20 < one.max(other), "{on:?}");
}

#[test]
fn only_his_fingertips_are_seen_below_the_edge() {
    let mut perch = perch(Job::Rest);
    perch.play.perform(Act::Hello);
    let mut below = 0;
    for _ in 0..60 {
        perch.step(1. / 60., 1.);
        let picture = draw(&perch, &inks(2.), 1.).expect("he is there");
        if picture.y + picture.height as i32 > 304 {
            below += 1;
            // Between his hands.
            assert_eq!(pixel(&picture, 200., 151.5, 2.)[3], 0);
        }
    }
    assert!(below > 0);
}

#[test]
fn he_is_never_larger_than_a_picture_may_be() {
    let mut perch = perch(Job::Rest);
    perch.play.sit_at(Some(Seat {
        edge: 90_000.,
        right: 90_000.,
        scale: 400.,
        field: (0., 90_000.),
        ..SEAT
    }));
    if let Some(picture) = draw(&perch, &inks(1.), 1.) {
        assert!(picture.width <= 4096 && picture.height <= 4096);
    }
}

#[test]
fn everything_that_flies_stays_in_his_field() {
    let mut perch = perch(Job::Rest);
    perch.play.perform(Act::Finishes { big: true });
    for frame in 0..240 {
        perch.step(1. / 60., 1. + f64::from(frame) / 60.);
        if let Some(picture) = draw(&perch, &inks(2.), 1.) {
            assert!(picture.x >= 0 && picture.x + picture.width as i32 <= 521);
            assert!(picture.y >= 0);
        }
    }
}

#[test]
fn numbers_that_are_none_draw_nothing() {
    let mut perch = perch(Job::Rest);
    perch.play.sit_at(Some(Seat {
        x: f32::NAN,
        ..SEAT
    }));
    assert!(draw(&perch, &inks(2.), 1.).is_none());
    perch.play.sit_at(None);
    assert!(draw(&perch, &inks(2.), 1.).is_none());
}

#[test]
fn a_pose_fades_into_the_next() {
    let one = |x, color: [u8; 4]| Picture {
        x,
        y: 3,
        width: 2,
        height: 1,
        bgra: [color, color].concat(),
    };
    let (old, new) = (one(10, [200, 0, 0, 255]), one(11, [0, 100, 0, 255]));
    let half = new.fading_from(&old, 0.5);
    assert_eq!((half.x, half.y, half.width, half.height), (10, 3, 3, 1));
    // Where both are, half of each; where one is, half of it is there, in its own colour.
    let wanted = [[200, 0, 0, 128], [100, 50, 0, 255], [0, 100, 0, 128]];
    assert_eq!(half.bgra, wanted.concat());
    assert_eq!(new.fading_from(&old, 1.).bgra[4..], new.bgra);
}

/// A sheet of all his faces, to look at: `cargo test -p aere-cue faces -- --ignored`, then `$AERE_CUE_SHEET` is a PPM picture.
#[test]
#[ignore = "writes a picture to look at"]
fn faces() {
    use crate::perch::{Doing, Ended};
    let path = std::env::var("AERE_CUE_SHEET").expect("AERE_CUE_SHEET names the file");
    let work = |doing, many| Job::Work { doing, many };
    let jobs = [
        Job::Rest,
        work(Doing::Think, false),
        work(Doing::Read, false),
        work(Doing::Write, false),
        work(Doing::Other, true),
        Job::Ask,
        Job::Stuck,
        Job::Spent,
        Job::Away,
    ];
    let acts = [
        (Act::Finishes { big: false }, 60),
        (Act::Finishes { big: true }, 50),
        (Act::Hello, 60),
        (Act::Hello, 125),
        (Act::Stroked, 30),
        (Act::Tapped(3), 14),
        (Act::Tapped(4), 14),
        (Act::Dozes, 180),
        (Act::Reels, 40),
        (Act::Stops, 20),
        (Act::Swallows, 6),
        (Act::Wonders, 40),
        (Act::Startled, 16),
        (Act::Refuses, 10),
        (Act::Lands { dizzy: true }, 30),
    ];
    let (cell_w, cell_h, columns) = (520usize, 320usize, 4usize);
    let count = jobs.len() + acts.len();
    let (w, h) = (cell_w * columns, cell_h * count.div_ceil(columns));
    let mut sheet = vec![0u8; w * h * 3];
    let dark = std::env::var_os("AERE_CUE_DARK").is_some();
    let mut inks = inks(2.);
    if dark {
        (inks.ink, inks.paper, inks.red) =
            ([0.95, 0.94, 0.9], [0.11, 0.11, 0.11], [1., 0.42, 0.42]);
    }
    let ground = inks.paper.map(|v| (v * 255.) as u8);
    for pixel in sheet.as_chunks_mut::<3>().0 {
        pixel.copy_from_slice(&ground);
    }
    for index in 0..count {
        let mut cue = perch(jobs.get(index).copied().unwrap_or_default());
        let mut now = 3.4;
        if let Some((act, frames)) = index.checked_sub(jobs.len()).map(|at| acts[at]) {
            if let Act::Finishes { big } = act {
                let news = News {
                    chat: "a".into(),
                    ended: Some(("t".into(), Ended::Well, if big { 500. } else { 1. })),
                    ..News::default()
                };
                cue.tell(&news, now);
            } else {
                cue.play.perform(act);
            }
            for _ in 0..frames {
                now += 1. / 60.;
                cue.play.step(1. / 60.);
            }
        }
        let (left, top) = (index % columns * cell_w, index / columns * cell_h);
        for x in 0..cell_w {
            let at = ((top + 300) * w + left + x) * 3;
            sheet[at..at + 3].copy_from_slice(&inks.ink.map(|v| (v * 255.) as u8));
        }
        let Some(picture) = draw(&cue, &inks, now) else {
            continue;
        };
        for (at, pixel) in picture.bgra.as_chunks::<4>().0.iter().enumerate() {
            let x = at % picture.width as usize + picture.x as usize;
            let y = at / picture.width as usize + picture.y as usize;
            if x < cell_w && y < cell_h {
                let to = ((top + y) * w + left + x) * 3;
                let cover = u32::from(pixel[3]);
                for part in 0..3 {
                    let (over, under) = (u32::from(pixel[2 - part]), u32::from(sheet[to + part]));
                    sheet[to + part] = ((over * cover + under * (255 - cover)) / 255) as u8;
                }
            }
        }
    }
    let mut file = format!("P6 {w} {h} 255\n").into_bytes();
    file.extend(sheet);
    std::fs::write(path, file).expect("written");
}

/// How long a picture takes: cargo test -p aere-cue --release costs -- --ignored --nocapture
#[test]
#[ignore = "prints times"]
fn what_he_costs() {
    use crate::perch::Doing;
    let work = |many| Job::Work {
        doing: Doing::Write,
        many,
    };
    for (job, pixels) in [
        (Job::Rest, 1.),
        (Job::Rest, 2.),
        (work(true), 1.),
        (work(true), 2.),
    ] {
        let perch = perch(job);
        let from = std::time::Instant::now();
        for frame in 0..500 {
            draw(&perch, &inks(pixels), f64::from(frame) / 20.).expect("he is there");
        }
        println!("{job:?} at {pixels}: {:?}", from.elapsed() / 500);
    }
    // The largest: he jumps for a big job, in paper and streamers.
    for pixels in [1., 2.] {
        let mut perch = perch(work(false));
        let ended = News {
            chat: "a".into(),
            ended: Some(("turn".into(), crate::perch::Ended::Well, 600.)),
            ..News::default()
        };
        perch.tell(&ended, 2.);
        let (mut took, mut frames, mut largest) = (std::time::Duration::ZERO, 0, 0);
        while perch.play.act().is_some() {
            perch.step(1. / 60., 2. + f64::from(frames) / 60.);
            let from = std::time::Instant::now();
            let picture = draw(&perch, &inks(pixels), 2.);
            took += from.elapsed();
            frames += 1;
            largest = largest.max(picture.map_or(0, |p| p.bgra.len()));
        }
        println!(
            "Confetti at {pixels}: {:?}, {frames} frames, at most {largest} bytes",
            took / frames.max(1)
        );
    }
}
