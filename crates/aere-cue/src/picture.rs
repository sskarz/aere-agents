//! His picture: every line of him as he stands now, filled and stroked into one small bitmap that holds him and what flies off him, and no more.

use crate::body::{Body, Eyes, HEIGHT, Mark, Part, Point, Stand, at};
use crate::fleck::{Ink, Kind};
use crate::peek::Peek;
use crate::perch::{MATE_SIZE, Perch, Seen};
use crate::play::{Play, Seat};
use tiny_skia::{
    Color, FillRule, FilterQuality, LineCap, LineJoin, Paint, Path, PathBuilder, Pattern, Pixmap,
    Rect, SpreadMode, Stroke, Transform,
};

/// Colours as red, green and blue, 0 to 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Inks {
    pub ink: [f32; 3],
    pub paper: [f32; 3],
    pub red: [f32; 3],
    /// Pixels of the screen to a point.
    pub pixels: f32,
}

/// Blue, green, red and cover for each pixel, the colours not multiplied by the cover (what GPUI takes).
#[derive(Debug, Clone, PartialEq)]
pub struct Picture {
    /// Its upper left corner in the view, in pixels.
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

impl Picture {
    /// This one, `part` of the way (0 to 1) from the other: with less motion a pose fades into the next.
    pub fn fading_from(&self, old: &Picture, part: f32) -> Picture {
        let (left, top) = (self.x.min(old.x), self.y.min(old.y));
        let right = (self.x + self.width as i32).max(old.x + old.width as i32);
        let bottom = (self.y + self.height as i32).max(old.y + old.height as i32);
        let (width, height) = ((right - left) as usize, (bottom - top) as usize);
        let mut sum = vec![[0f32; 4]; width * height];
        for (one, share) in [(old, 1. - part.clamp(0., 1.)), (self, part.clamp(0., 1.))] {
            let across = (one.x - left) as usize;
            let rows = one.bgra.chunks_exact(one.width as usize * 4);
            for (y, row) in ((one.y - top) as usize..).zip(rows) {
                let into = &mut sum[y * width + across..];
                for (to, pixel) in into.iter_mut().zip(row.as_chunks::<4>().0) {
                    let cover = f32::from(pixel[3]) * share;
                    for (to, color) in to.iter_mut().zip(&pixel[..3]) {
                        *to += f32::from(*color) * cover;
                    }
                    to[3] += cover;
                }
            }
        }
        let whole = |[b, g, r, a]: [f32; 4]| {
            let of = |v: f32| if a > 0. { (v / a).round() as u8 } else { 0 };
            [of(b), of(g), of(r), a.round() as u8]
        };
        Picture {
            x: left,
            y: top,
            width: width as u32,
            height: height as u32,
            bgra: sum.into_iter().flat_map(whole).collect(),
        }
    }
}

/// No side of a picture is longer (pixels).
const LONGEST: f32 = 4096.;
/// A square of the checkered shadow (points).
const CHECK: f32 = 1.5;
/// How far his shadow falls, in the icon's units.
const SHADE: f32 = 4.5;

#[derive(Debug, Clone, Copy)]
enum Fill {
    Solid([f32; 3], f32),
    Checks([f32; 3]),
}

#[derive(Debug)]
struct Shape {
    path: Path,
    fill: Fill,
    /// A line this wide, or filled.
    line: Option<f32>,
    round: bool,
    place: Transform,
}

/// The shapes of one drawing, in points of the view.
#[derive(Debug, Default)]
struct Shapes(Vec<Shape>);

impl Shapes {
    fn add(&mut self, path: Option<Path>, fill: Fill, line: Option<f32>, place: Transform) {
        self.add_with(true, path, fill, line, place);
    }

    /// `round`: so are the ends of a line.
    fn add_with(
        &mut self,
        round: bool,
        path: Option<Path>,
        fill: Fill,
        line: Option<f32>,
        place: Transform,
    ) {
        // (A path that isn't one, or a number that isn't, draws nothing.)
        if let Some(path) = path {
            self.0.push(Shape {
                path,
                fill,
                line,
                round,
                place,
            });
        }
    }

    /// Left, top, right and bottom of all of it, in pixels.
    fn bounds(&self, pixels: f32) -> Option<[f32; 4]> {
        let mut all: Option<[f32; 4]> = None;
        for shape in &self.0 {
            let place = shape.place.post_scale(pixels, pixels);
            let Some(rect) = shape.path.bounds().transform(place) else {
                continue;
            };
            let wide = shape.line.unwrap_or(0.) / 2. * scale_of(&place) + 1.;
            let one = [
                rect.left() - wide,
                rect.top() - wide,
                rect.right() + wide,
                rect.bottom() + wide,
            ];
            let all = all.get_or_insert(one);
            for side in 0..2 {
                all[side] = all[side].min(one[side]);
                all[side + 2] = all[side + 2].max(one[side + 2]);
            }
        }
        all.filter(|all| all.iter().all(|side| side.is_finite()))
    }

    fn paint(&self, on: &mut Pixmap, pixels: f32, origin: (f32, f32)) {
        for shape in &self.0 {
            let place = shape
                .place
                .post_scale(pixels, pixels)
                .post_translate(-origin.0, -origin.1);
            let tile;
            let mut paint = Paint::default();
            match shape.fill {
                Fill::Solid([r, g, b], cover) => {
                    let part = |v: f32| v.clamp(0., 1.);
                    let color = Color::from_rgba(part(r), part(g), part(b), part(cover));
                    paint.set_color(color.unwrap_or(Color::TRANSPARENT));
                }
                Fill::Checks([r, g, b]) => {
                    let side = (CHECK * pixels).round().clamp(1., 16.);
                    let Some(checks) = checks(side, [r, g, b]) else {
                        continue;
                    };
                    tile = checks;
                    // (The squares lie still on the screen while he moves.)
                    let whole = 2. * side;
                    let still = Transform::from_translate(
                        -origin.0.rem_euclid(whole),
                        -origin.1.rem_euclid(whole),
                    );
                    let Some(back) = place.invert() else { continue };
                    paint.shader = Pattern::new(
                        tile.as_ref(),
                        SpreadMode::Repeat,
                        FilterQuality::Nearest,
                        1.,
                        still.post_concat(back),
                    );
                }
            }
            match shape.line {
                Some(width) => {
                    let stroke = Stroke {
                        width,
                        line_cap: if shape.round {
                            LineCap::Round
                        } else {
                            LineCap::Butt
                        },
                        line_join: LineJoin::Round,
                        ..Stroke::default()
                    };
                    on.stroke_path(&shape.path, &paint, &stroke, place, None);
                }
                None => on.fill_path(&shape.path, &paint, FillRule::Winding, place, None),
            }
        }
    }
}

fn scale_of(place: &Transform) -> f32 {
    let (x, y) = (place.sx.hypot(place.ky), place.kx.hypot(place.sy));
    x.max(y)
}

fn checks(side: f32, color: [f32; 3]) -> Option<Pixmap> {
    let whole = 2 * side as u32;
    let mut tile = Pixmap::new(whole, whole)?;
    let mut paint = Paint::default();
    paint.set_color(Color::from_rgba(color[0], color[1], color[2], 1.)?);
    paint.anti_alias = false;
    for corner in [0., side] {
        let square = Rect::from_xywh(corner, corner, side, side)?;
        tile.fill_rect(square, &paint, Transform::identity(), None);
    }
    Some(tile)
}

fn lines(points: &[Point], closed: bool) -> Option<Path> {
    let mut path = PathBuilder::new();
    let (first, rest) = points.split_first()?;
    path.move_to(first.x, first.y);
    for point in rest {
        path.line_to(point.x, point.y);
    }
    if closed {
        path.close();
    }
    path.finish()
}

fn oval(rx: f32, ry: f32) -> Option<Path> {
    PathBuilder::from_oval(Rect::from_ltrb(-rx, -ry, rx, ry)?)
}

/// An eye shut, squeezed or dizzy, from its middle.
fn eye_line(eyes: Eyes) -> Option<Path> {
    let mut path = PathBuilder::new();
    match eyes {
        Eyes::Happy => {
            path.move_to(-9., 3.);
            path.quad_to(0., -12., 9., 3.);
        }
        // (The left one; the right one is its mirror image.)
        Eyes::Squeezed => {
            path.move_to(-8., -7.);
            path.line_to(6., 0.);
            path.line_to(-8., 7.);
        }
        Eyes::Dizzy => {
            path.move_to(1., 0.);
            for step in 1..=40u8 {
                let part = f32::from(step) / 40.;
                let (sin, cos) = (part * 4.6 * std::f32::consts::PI).sin_cos();
                let far = 1. + 10.5 * part;
                path.line_to(far * cos, far * sin);
            }
        }
        _ => {
            path.move_to(-9., 0.);
            path.quad_to(0., 10., 9., 0.);
        }
    }
    path.finish()
}

fn cloud() -> Option<Path> {
    let mut path = PathBuilder::new();
    path.push_circle(-39., 18., 4.);
    path.push_circle(-28.5, 10.5, 5.5);
    path.move_to(-20., -2.);
    path.cubic_to(-28., -8., -24., -20., -13., -19.);
    path.cubic_to(-9., -30., 9., -31., 14., -21.);
    path.cubic_to(26., -24., 33., -9., 24., -2.);
    path.cubic_to(24., 9., 9., 12., 3., 6.);
    path.cubic_to(-5., 13., -18., 9., -20., -2.);
    path.close();
    path.finish()
}

fn mark(mark: Mark) -> Option<Path> {
    let mut path = PathBuilder::new();
    match mark {
        Mark::Bang => {
            path.move_to(0., -8.);
            path.line_to(0., 1.5);
            path.move_to(0., 8.);
            path.line_to(0., 8.1);
        }
        Mark::Question => {
            path.move_to(-5., -4.5);
            path.cubic_to(-5., -11., 5., -11., 5., -4.5);
            path.cubic_to(5., -1., 0., -1., 0., 2.5);
            path.move_to(0., 8.5);
            path.line_to(0., 8.6);
        }
    }
    path.finish()
}

/// A thing at a point of the card, turned (radians) and as large as this.
fn on_card(card: Transform, to: Point, angle: f32, size: Point) -> Transform {
    Transform::from_scale(size.x, size.y)
        .post_rotate(angle.to_degrees())
        .post_translate(to.x, to.y)
        .post_concat(card)
}

/// Where his card's own points are in the view.
fn card_at(foot: Point, scale: f32) -> Transform {
    Transform::from_translate(0., -HEIGHT)
        .post_scale(scale, scale)
        .post_translate(foot.x, foot.y)
}

/// It falls to the right of him and below, whichever way he is turned.
fn shadow(out: &mut Shapes, body: &Body, seen: &Seen, foot: Point, scale: f32, inks: &Inks) {
    if body.share(Part::Pale) < 0.02 {
        let shade = card_at(foot, scale).pre_translate(SHADE, SHADE);
        let path = lines(&body.outline(&body.stand_leaning(seen.lean)), true);
        out.add(path.clone(), Fill::Checks(inks.ink), None, shade);
        out.add(path, Fill::Checks(inks.ink), Some(5.8), shade);
    }
}

/// All of him, his foot at `foot`.
fn body(
    out: &mut Shapes,
    body: &Body,
    seen: &Seen,
    foot: Point,
    scale: f32,
    now: f32,
    inks: &Inks,
) {
    let faint = 1. - 0.5 * body.share(Part::Pale);
    let solid = |color| Fill::Solid(color, faint);
    let card = card_at(foot, scale);
    let stand = body.stand_leaning(seen.lean);
    let outline = body.outline(&stand);
    let paper = |out: &mut Shapes, path: Option<Path>, width: f32, place: Transform| {
        out.add(path.clone(), solid(inks.paper), None, place);
        out.add(path, solid(inks.ink), Some(width), place);
    };

    // Beside him, on the side where there is room.
    let puffed = body.get(Part::Cloud);
    if puffed > 0.02 {
        let place = on_card(card, stand.at(-90., 32.), 0., at(-puffed, puffed));
        paper(out, cloud(), 4.5, place);
        for (x, hop) in [2., -9., 13.]
            .into_iter()
            .zip([1usize, 2, 0].map(|i| seen.dots[i]))
        {
            let dot = PathBuilder::from_circle(x, -8. - 5. * hop, 3.4);
            out.add(dot, solid(inks.ink), None, place);
        }
    }

    let sheet = lines(&outline, true);
    out.add(sheet.clone(), solid(inks.paper), None, card);
    // (It ends at his sides.)
    out.add_with(
        false,
        lines(&body.rule(&stand), false),
        solid(inks.red),
        Some(6.6),
        card,
    );
    let words = if stand.is_back() {
        1.
    } else {
        body.share(Part::Words)
    };
    for word in body.words(&stand, seen.written) {
        let fill = Fill::Solid(inks.ink, 0.6 * words * faint);
        out.add(lines(&word, false), fill, Some(3.6), card);
    }
    out.add(sheet, solid(inks.ink), Some(5.8), card);
    if let Some(ear) = body.ear(&stand) {
        paper(out, lines(&ear, true), 5.2, card);
    }
    if stand.front() >= 0.1 {
        for side in [-1., 1.] {
            eye(out, side, body, seen, &stand, card, now, inks, faint);
        }
    }

    // What is on the card turns away with it.
    let front = (stand.front() * 1.4).min(1.);
    let mut badge = |x, y, turned: f32, size: f32, [fill, rim, sign]: [[f32; 3]; 3], path, wide| {
        if size > 0.02 {
            let angle = turned + stand.angle(y);
            let place = on_card(card, stand.at(x, y), angle, at(size, size));
            let round = PathBuilder::from_circle(0., 0., 16.5);
            out.add(round.clone(), solid(fill), None, place);
            out.add(round, solid(rim), Some(5.), place);
            out.add(path, solid(sign), Some(wide), place);
        }
    };
    let check = lines(&[at(-7.5, 0.5), at(-2., 6.5), at(8., -6.)], false);
    let (red, sheet) = (inks.red, inks.paper);
    let stamp = body.get(Part::Stamp) * front;
    badge(31., 63., -0.14, stamp, [sheet, red, red], check, 5.);
    let marked = body.get(Part::Mark) * front;
    badge(
        37.,
        4.,
        0.,
        marked,
        [red, sheet, sheet],
        mark(body.badge),
        5.5,
    );
}

#[allow(clippy::too_many_arguments)]
fn eye(
    out: &mut Shapes,
    side: f32,
    body: &Body,
    seen: &Seen,
    stand: &Stand,
    card: Transform,
    now: f32,
    inks: &Inks,
    faint: f32,
) {
    let solid = |color| Fill::Solid(color, faint);
    let look = at(
        body.get(Part::LookX) + seen.eyes.x,
        body.get(Part::LookY) + seen.eyes.y,
    );
    let place = on_card(
        card,
        stand.at(side * 15.6 + 5. * look.x, 42.4 + 4.5 * look.y),
        stand.angle(42.4),
        at(stand.scale.x, 1. + (stand.scale.y - 1.) * 0.6),
    );
    let lid = body.share(Part::Lid) * seen.lids;
    if lid <= 0.16 {
        // (An open eye that blinks is a short line for a moment.)
        let (line, turned, width) = match body.eyes {
            Eyes::Dizzy => (Eyes::Dizzy, now * 9.6 * side, 3.4),
            eyes if eyes.is_line() => (eyes, 0., 5.),
            _ => (Eyes::Shut, 0., 5.),
        };
        let mirrored = if line == Eyes::Squeezed { -side } else { 1. };
        let place = place
            .pre_rotate(turned.to_degrees())
            .pre_scale(mirrored, 1.);
        return out.add(eye_line(line), solid(inks.ink), Some(width), place);
    }
    let (odd, big) = (side * body.get(Part::Odd), body.get(Part::Big));
    let ball = place.pre_scale(big * (1. - 0.2 * odd), big * lid * (1. - 0.24 * odd));
    out.add(oval(9.8, 12.6), solid(inks.ink), None, ball);
    let down = if look.y > 0. { 7. } else { 2. };
    let glint = PathBuilder::from_circle(2.4 + 2.2 * look.x, -4.4 + down * look.y, 4.8);
    out.add(glint, solid(inks.paper), None, ball);
    let cap = body.share(Part::Cap);
    if cap > 0.06 {
        let (y, slant) = (-15. + 17. * cap, -side * body.get(Part::Slant) * 11.);
        let over = [
            at(-13.5, -18.),
            at(13.5, -18.),
            at(13.5, y + slant),
            at(-13.5, y - slant),
        ];
        out.add(lines(&over, true), solid(inks.paper), None, place);
        let line = [at(-10.5, y - 0.8 * slant), at(10.5, y + 0.8 * slant)];
        out.add(lines(&line, false), solid(inks.ink), Some(4.6), place);
    }
}

/// What is before the edge: his fingertips on it, and what flies off him.
fn before(out: &mut Shapes, play: &Play, inks: &Inks) {
    let here = Transform::identity();
    if let (Some((tips, far)), Some(seat)) = (play.fingers(), play.seat()) {
        let scale = seat.scale;
        let half = 5.4 * scale;
        for tip in tips {
            let top = tip.y - 2. * scale * far;
            let low = (tip.y + 11. * scale * far - half).max(top);
            let line = [at(tip.x, top), at(tip.x, low + 0.01)];
            // (A thick line with a thinner one in it: a finger with its outline.)
            let ink = Fill::Solid(inks.ink, 1.);
            out.add(
                lines(&line, false),
                ink,
                Some(2. * half + 4.6 * scale),
                here,
            );
            let paper = Fill::Solid(inks.paper, 1.);
            out.add(
                lines(&line, false),
                paper,
                Some(2. * half - 4.6 * scale),
                here,
            );
        }
    }
    for fleck in &play.flecks {
        let Some(shown) = fleck.shown(play.now()) else {
            continue;
        };
        let color = match fleck.ink {
            Ink::Pen => inks.ink,
            Ink::Paper => inks.paper,
            Ink::Red => inks.red,
        };
        let fill = Fill::Solid(color, shown.opacity);
        let there = || on_card(here, shown.to, shown.angle, shown.size);
        match fleck.kind {
            Kind::Tick { .. } | Kind::Dash { .. } => {
                let width = 3.4 * fleck.scale.max(0.5);
                out.add(
                    lines(&[shown.from, shown.to], false),
                    fill,
                    Some(width),
                    here,
                );
            }
            Kind::Z => {
                let z = [at(-7., -7.), at(7., -7.), at(-7., 7.), at(7., 7.)];
                out.add(lines(&z, false), fill, Some(4.), there());
            }
            Kind::Paper { side, .. } => {
                let rect = Rect::from_xywh(-side / 2., -side * 0.65, side, side * 1.3);
                let path = rect.map(PathBuilder::from_rect);
                out.add(path.clone(), fill, None, there());
                out.add(
                    path,
                    Fill::Solid(inks.ink, shown.opacity),
                    Some(1.4),
                    there(),
                );
            }
        }
    }
}

/// How he looks at `now`. None: nothing of him is to be seen.
pub fn draw(perch: &Perch, inks: &Inks, now: f64) -> Option<Picture> {
    let play = &perch.play;
    let seat = *play.seat()?;
    let scale = seat.scale;
    let (mut behind, mut front) = (Shapes::default(), Shapes::default());
    let out = play.is_out();
    for (index, mate) in perch.mates.iter().enumerate() {
        if mate.up.value > 0. {
            let size = scale * MATE_SIZE;
            let foot = at(
                play.rests_at() + mate.x * scale,
                seat.edge - mate.up.value + HEIGHT * size,
            );
            let seen = perch.seen(now, index + 1);
            shadow(&mut behind, &mate.body, &seen, foot, size, inks);
            body(&mut behind, &mate.body, &seen, foot, size, 0., inks);
        }
    }
    if !play.is_gone() {
        let on = if out { &mut front } else { &mut behind };
        let seen = perch.seen(now, 0);
        shadow(on, &play.body, &seen, play.foot(), scale, inks);
        body(on, &play.body, &seen, play.foot(), scale, play.now(), inks);
    }
    before(&mut front, play, inks);
    painted(&behind, &front, &seat, inks)
}

/// How he looks on his button at `now`, with the edge he looks over and the pen on it.
pub fn draw_peek(peek: &Peek, inks: &Inks, now: f64) -> Option<Picture> {
    let play = &peek.play;
    let seat = *play.seat()?;
    let (mut behind, mut front) = (Shapes::default(), Shapes::default());
    let (seen, clock) = (peek.seen(now), play.now());
    body(
        &mut behind,
        &play.body,
        &seen,
        play.foot(),
        seat.scale,
        clock,
        inks,
    );
    let here = Transform::identity();
    let mut edge = PathBuilder::new();
    edge.move_to(4., 24.7);
    edge.cubic_to(11., 24.2, 20., 25.1, 30., 24.4);
    front.add(edge.finish(), Fill::Solid(inks.ink, 1.), Some(1.5), here);
    if let Some(([from, to], cover)) = peek.pen(now) {
        let line = lines(&[at(from, 24.6), at(to, 24.6)], false);
        front.add(line, Fill::Solid(inks.red, cover), Some(2.), here);
    }
    before(&mut front, play, inks);
    painted(&behind, &front, &seat, inks)
}

fn painted(behind: &Shapes, front: &Shapes, seat: &Seat, inks: &Inks) -> Option<Picture> {
    let pixels = inks.pixels;
    // Nothing of what is behind the edge shows below it, nor anything outside his field.
    let edge = (seat.edge * pixels).round();
    let hidden = |all: [f32; 4]| [all[0], all[1], all[2], all[3].min(edge)];
    let mut all = behind.bounds(pixels).map(hidden);
    if let Some(more) = front.bounds(pixels) {
        all = Some(match all {
            Some(one) => [
                one[0].min(more[0]),
                one[1].min(more[1]),
                one[2].max(more[2]),
                one[3].max(more[3]),
            ],
            None => more,
        });
    }
    let [left, top, right, bottom] = all?;
    let (left, right) = (
        left.max(seat.field.0 * pixels).floor(),
        right.min(seat.field.1 * pixels).ceil(),
    );
    let (top, bottom) = (top.max(seat.top * pixels).floor(), bottom.ceil());
    let (width, height) = ((right - left).min(LONGEST), (bottom - top).min(LONGEST));
    if width < 1. || height < 1. {
        return None;
    }
    let mut map = Pixmap::new(width as u32, height as u32)?;
    behind.paint(&mut map, pixels, (left, top));
    let row = width as usize * 4;
    let shown = ((edge - top).clamp(0., height) as usize) * row;
    map.data_mut()[shown..].fill(0);
    front.paint(&mut map, pixels, (left, top));

    let mut bgra = map.take();
    for pixel in bgra.as_chunks_mut::<4>().0 {
        let cover = u32::from(pixel[3]);
        if cover != 0 && cover != 255 {
            for part in &mut pixel[..3] {
                *part = ((u32::from(*part) * 255 + cover / 2) / cover).min(255) as u8;
            }
        }
        pixel.swap(0, 2);
    }
    Some(Picture {
        x: left as i32,
        y: top as i32,
        width: width as u32,
        height: height as u32,
        bgra,
    })
}

#[cfg(test)]
#[path = "picture_tests.rs"]
mod tests;
