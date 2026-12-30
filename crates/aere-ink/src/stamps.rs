//! A project's icon as today's Mac app draws it (`ProjectStamps.swift` and the pen of `ScribblePen.swift` there): a small drawing on a card with
//! a wobbly edge, stuck on a little crooked. The same stamp looks the same on every redraw, down to its wobbles.
//!
//! Drawn once for each size it is shown in, as SVGs of one colour: what fills the card, and the lines on it.

use std::f64::consts::{PI, TAU};
use std::fmt::Write as _;

/// The names of the drawings, as they are kept.
pub const SHAPES: [&str; 12] = [
    "star", "rocket", "leaf", "bolt", "heart", "flag", "book", "pencil", "flask", "globe", "moon",
    "spiral",
];
/// How the pen's wobbles fall.
const SEED: i64 = 7;
/// A drawing larger than this isn't one of these.
const MOST: f64 = 512.;

type Point = (f64, f64);

/// In -1...1, the same for the same numbers.
fn hash(n: i64, seed: i64) -> f64 {
    const A: u64 = 0xBF58_476D_1CE4_E5B9;
    let mut x = (n as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x ^= (seed as u64).wrapping_mul(A);
    x = (x ^ (x >> 30)).wrapping_mul(A);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;
    (x >> 11) as f64 / (1_u64 << 53) as f64 * 2. - 1.
}

fn jitter(seed: i64, salt: i64) -> f64 {
    hash(salt, seed)
}

fn noise(x: f64, seed: i64) -> f64 {
    let (at, f) = (x.floor() as i64, x - x.floor());
    let u = f * f * (3. - 2. * f);
    hash(at, seed) * (1. - u) + hash(at + 1, seed) * u
}

/// A slow bend, and a little tremor of the hand.
fn wobble(x: f64, seed: i64) -> f64 {
    noise(x, seed) * 0.78 + noise(x * 2.7 + 17.3, seed + 101) * 0.22
}

/// The card's place in its square, and the turn it is stuck on with.
struct Card {
    side: f64,
    turn: f64,
}

impl Card {
    fn new(side: f64) -> Self {
        let turn = (-5. + jitter(SEED, 9) * 2.).to_radians();
        Self { side, turn }
    }

    /// Everything on it is turned with it.
    fn turned(&self, (x, y): Point) -> Point {
        let middle = self.side / 2.;
        let (x, y) = (x - middle, y - middle);
        let (sin, cos) = self.turn.sin_cos();
        (middle + x * cos - y * sin, middle + x * sin + y * cos)
    }

    /// How far its edge lies inside the square.
    fn inset(&self) -> f64 {
        self.side * 0.06
    }
}

/// Lines as the text of an SVG path.
struct Lines<'a> {
    card: &'a Card,
    text: String,
}

impl Lines<'_> {
    fn put(&mut self, letter: char, points: &[Point]) {
        self.text.push(letter);
        for (n, point) in points.iter().enumerate() {
            let (x, y) = self.card.turned(*point);
            let gap = if n > 0 { " " } else { "" };
            // (Writing to a text can't fail.)
            let _ = write!(self.text, "{gap}{x:.2} {y:.2}");
        }
    }

    /// One line through all of the points, bent like a hand would.
    fn curve(&mut self, points: &[Point]) {
        let Some(first) = points.first() else { return };
        self.put('M', &[*first]);
        if let [_, last] = points {
            return self.put('L', &[*last]);
        }
        let at = |i: usize| points[i.min(points.len() - 1)];
        for i in 0..points.len() - 1 {
            let (p0, p1, p2, p3) = (at(i.saturating_sub(1)), at(i), at(i + 1), at(i + 2));
            self.put(
                'C',
                &[
                    (p1.0 + (p2.0 - p0.0) / 6., p1.1 + (p2.1 - p0.1) / 6.),
                    (p2.0 - (p3.0 - p1.0) / 6., p2.1 - (p3.1 - p1.1) / 6.),
                    p2,
                ],
            );
        }
    }
}

/// Points along a line drawn by hand.
fn line(a: Point, b: Point, seed: i64, amount: f64, step: f64) -> Vec<Point> {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let length = dx.hypot(dy).max(0.001);
    let (ux, uy) = (dx / length, dy / length);
    let n = ((length / step) as usize).max(2);
    let point = |i| {
        let along = length * i as f64 / n as f64;
        let off = wobble(along / 46., seed) * amount;
        (a.0 + ux * along - uy * off, a.1 + uy * along + ux * off)
    };
    (0..=n).map(point).collect()
}

/// An ellipse that goes on a little past where it began.
fn ring(
    middle: Point,
    radius: Point,
    seed: i64,
    extra: f64,
    tilt: f64,
    drift: f64,
    by: f64,
) -> Vec<Point> {
    let from = -PI * 0.62 + jitter(seed, 5) * 0.25;
    let total = TAU * (1. + extra);
    let (sin, cos) = (tilt + jitter(seed, 6) * 2.).to_radians().sin_cos();
    let point = |i| {
        let f = f64::from(i) / 72.;
        let a = from + total * f;
        let k = 1. + wobble(a * 1.1, seed) * by + (f - 0.5) * drift;
        let (x, y) = (radius.0 * k * a.cos(), radius.1 * k * a.sin());
        (middle.0 + x * cos - y * sin, middle.1 + x * sin + y * cos)
    };
    (0..=72).map(point).collect()
}

/// A place on the edge of a card, which way is out there, and where on a straight side it is.
struct Edge {
    at: Point,
    out: Point,
    side: Option<(usize, f64)>,
}

/// The edge of a square of `size` whose corners are round by `radii` (upper left, upper right, lower right, lower left).
fn edge(size: f64, radii: [f64; 4], total: f64, along: f64) -> Edge {
    let mut left = along.rem_euclid(total);
    let [tl, tr, br, bl] = radii;
    let sides = [
        ((tl, 0.), (size - tr, 0.), (0., -1.), tr, (size - tr, tr)),
        (
            (size, tr),
            (size, size - br),
            (1., 0.),
            br,
            (size - br, size - br),
        ),
        ((size - br, size), (bl, size), (0., 1.), bl, (bl, size - bl)),
        ((0., size - bl), (0., tl), (-1., 0.), tl, (tl, tl)),
    ];
    for (side, (from, to, out, radius, middle)) in sides.into_iter().enumerate() {
        let length = (to.0 - from.0).abs() + (to.1 - from.1).abs();
        if left <= length {
            let t = if length > 0. { left / length } else { 0. };
            let at = (from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
            let side = Some((side, t));
            return Edge { at, out, side };
        }
        left -= length;
        let round = PI / 2. * radius;
        if left <= round {
            let turn = (side as f64 - 1.) * PI / 2. + if radius > 0. { left / radius } else { 0. };
            let out = (turn.cos(), turn.sin());
            let at = (middle.0 + radius * out.0, middle.1 + radius * out.1);
            return Edge {
                at,
                out,
                side: None,
            };
        }
        left -= round;
    }
    // (Rounding only: that is where it began.)
    Edge {
        at: (tl, 0.),
        out: (0., -1.),
        side: None,
    }
}

/// The card's edge: closed, or as the pen goes round it, a little past its start.
fn card_edge(side: f64, is_line: bool) -> Vec<Point> {
    let inset = side * 0.06;
    let size = side - 2. * inset;
    let amount = (side / 60.).max(0.25);
    let unit = |salt: i64| (jitter(SEED, 40 + salt) + 1.) / 2.;
    let (start, backwards) = (unit(0), unit(1) < 0.3);
    let (lap, tail) = (0.04 + 0.08 * unit(2), jitter(SEED, 43));
    let bow = [10, 11, 12, 13].map(|salt| -1. + 1.3 * unit(salt));

    let most = size / 2.;
    let base = (side * 0.24).min(most);
    let radii = [4, 5, 6, 7].map(|salt| most.min(base * (0.82 + 0.36 * unit(salt))));
    let round: f64 = radii.iter().sum();
    let total = 4. * size - 2. * round + PI / 2. * round;
    let scale = (size / 40.).clamp(0.6, 1.4);
    let amount = amount * scale;
    let start = start * total;
    let lap = match is_line {
        true => (total * lap).min(40.).min(total * 0.3).max(3.),
        false => 0.,
    };
    let whole = total + lap;
    let n = ((whole / 5.) as usize).max(12);

    let offset = |noise: f64, side: Option<(usize, f64)>| {
        let bowed = side.map_or(0., |(side, t)| 0.55 * bow[side] * (PI * t).sin());
        (amount * (noise * 0.85 - 0.3) + amount * bowed).clamp(-1.1, 0.3)
    };
    let sign = if tail >= 0. { 1. } else { -1. };
    let first = offset(wobble(0., SEED), None);
    let last = (first + sign * (0.5 + 0.4 * tail.abs())).clamp(-1., 0.7);
    let steps = if is_line { 0..=n } else { 0..=n - 1 };
    let mut points: Vec<Point> = steps
        .map(|i| {
            let gone = whole * i as f64 / n as f64;
            let there = if backwards {
                start - gone
            } else {
                start + gone
            };
            let hit = edge(size, radii, total, there);
            let mut off = offset(wobble(gone / 42., SEED), hit.side.filter(|_| gone <= total));
            if is_line && gone > total - lap * 0.5 {
                // It lands beside its first line.
                let w = ((gone - (total - lap * 0.5)) / (lap * 1.5).max(1.)).min(1.);
                let flick = if tail >= 0. { 0.3 } else { -0.2 };
                off += (last - off) * (w * w * (3. - 2. * w));
                off += flick * ((gone - total) / lap.max(1.)).max(0.);
                off = off.clamp(-1.1, 0.8);
            }
            let (x, y) = (hit.at.0 + hit.out.0 * off, hit.at.1 + hit.out.1 * off);
            (inset + x, inset + y)
        })
        .collect();
    if !is_line {
        points.push(points[0]);
    }
    points
}

/// The drawing on the card, in a square of `size` whose upper left is at `from`.
struct Art<'a, 'b> {
    lines: &'a mut Lines<'b>,
    from: f64,
    size: f64,
    seed: i64,
    salt: i64,
}

impl Art<'_, '_> {
    fn at(&self, (x, y): Point) -> Point {
        (self.from + x * self.size, self.from + y * self.size)
    }

    fn wobble(&self) -> f64 {
        (self.size / 70.).max(0.15)
    }

    fn line(&mut self, points: &[Point]) {
        let mut all = Vec::new();
        for pair in points.windows(2) {
            self.salt += 1;
            let (a, b) = (self.at(pair[0]), self.at(pair[1]));
            let step = (self.size / 8.).max(2.);
            let part = line(a, b, self.seed + self.salt, self.wobble(), step);
            let is_first = all.is_empty();
            all.extend(part.into_iter().skip(usize::from(!is_first)));
        }
        self.lines.curve(&all);
    }

    fn curve(&mut self, points: &[Point]) {
        self.salt += 1;
        let (seed, by) = (self.seed + self.salt, self.wobble() * 0.6);
        let points = points.iter().enumerate().map(|(n, point)| {
            let (x, y) = self.at(*point);
            let n = n as i64;
            (x + jitter(seed, n) * by, y + jitter(seed, n + 50) * by)
        });
        let points: Vec<_> = points.collect();
        self.lines.curve(&points);
    }

    fn ring(&mut self, middle: Point, radius: f64, extra: f64) {
        self.salt += 1;
        let r = radius * self.size;
        let seed = self.seed + self.salt;
        let points = ring(self.at(middle), (r, r), seed, extra, 0., 0.02, 0.02);
        self.lines.curve(&points);
    }

    fn draw(&mut self, shape: &str) {
        match shape {
            "star" => {
                let point = |i: i32| {
                    let turn = -PI / 2. + f64::from(i % 10) * PI / 5.;
                    let r = if i % 2 == 0 { 0.5 } else { 0.21 };
                    (0.5 + r * turn.cos(), 0.53 + r * turn.sin())
                };
                self.line(&(0..=10).map(point).collect::<Vec<_>>());
            }
            "rocket" => {
                self.curve(&[
                    (0.5, 0.),
                    (0.68, 0.22),
                    (0.7, 0.62),
                    (0.5, 0.7),
                    (0.3, 0.62),
                    (0.32, 0.22),
                    (0.5, 0.),
                ]);
                self.line(&[(0.32, 0.5), (0.12, 0.78), (0.32, 0.7)]);
                self.line(&[(0.68, 0.5), (0.88, 0.78), (0.68, 0.7)]);
                self.line(&[(0.42, 0.78), (0.5, 1.), (0.58, 0.78)]);
                self.ring((0.5, 0.33), 0.08, 0.05);
            }
            "leaf" => {
                self.curve(&[(0.12, 0.88), (0.15, 0.45), (0.45, 0.12), (0.9, 0.08)]);
                self.curve(&[(0.9, 0.08), (0.85, 0.55), (0.55, 0.85), (0.12, 0.88)]);
                self.line(&[(0.12, 0.88), (0.62, 0.38)]);
            }
            "bolt" => self.line(&[
                (0.6, 0.),
                (0.2, 0.55),
                (0.48, 0.55),
                (0.36, 1.),
                (0.82, 0.4),
                (0.53, 0.4),
                (0.6, 0.),
            ]),
            "heart" => {
                self.curve(&[
                    (0.5, 0.92),
                    (0.12, 0.55),
                    (0.08, 0.25),
                    (0.28, 0.1),
                    (0.5, 0.28),
                ]);
                self.curve(&[
                    (0.5, 0.28),
                    (0.72, 0.1),
                    (0.92, 0.25),
                    (0.88, 0.55),
                    (0.5, 0.92),
                ]);
            }
            "flag" => {
                self.line(&[(0.16, 1.), (0.16, 0.)]);
                self.curve(&[(0.16, 0.06), (0.4, -0.02), (0.6, 0.14), (0.88, 0.06)]);
                self.line(&[(0.88, 0.06), (0.88, 0.52)]);
                self.curve(&[(0.88, 0.52), (0.6, 0.6), (0.4, 0.44), (0.16, 0.52)]);
            }
            "book" => {
                self.line(&[(0.5, 0.18), (0.5, 0.92)]);
                self.curve(&[(0.5, 0.18), (0.3, 0.08), (0.04, 0.12)]);
                self.line(&[(0.04, 0.12), (0.04, 0.84)]);
                self.curve(&[(0.04, 0.84), (0.3, 0.8), (0.5, 0.92)]);
                self.curve(&[(0.5, 0.18), (0.7, 0.08), (0.96, 0.12)]);
                self.line(&[(0.96, 0.12), (0.96, 0.84)]);
                self.curve(&[(0.96, 0.84), (0.7, 0.8), (0.5, 0.92)]);
            }
            "pencil" => {
                self.line(&[
                    (0.72, 0.04),
                    (0.96, 0.28),
                    (0.3, 0.94),
                    (0.06, 0.94),
                    (0.06, 0.7),
                    (0.72, 0.04),
                ]);
                self.line(&[(0.06, 0.7), (0.3, 0.94)]);
                self.line(&[(0.6, 0.16), (0.84, 0.4)]);
            }
            "flask" => {
                self.line(&[(0.38, 0.), (0.62, 0.)]);
                self.line(&[
                    (0.42, 0.),
                    (0.42, 0.34),
                    (0.08, 0.92),
                    (0.92, 0.92),
                    (0.58, 0.34),
                    (0.58, 0.),
                ]);
                self.curve(&[(0.22, 0.68), (0.4, 0.62), (0.6, 0.72), (0.78, 0.66)]);
            }
            "globe" => {
                self.ring((0.5, 0.5), 0.46, 0.1);
                self.curve(&[(0.05, 0.5), (0.3, 0.56), (0.7, 0.56), (0.95, 0.5)]);
                self.curve(&[(0.5, 0.04), (0.3, 0.3), (0.3, 0.7), (0.5, 0.96)]);
                self.curve(&[(0.5, 0.04), (0.7, 0.3), (0.7, 0.7), (0.5, 0.96)]);
            }
            "moon" => {
                self.curve(&[
                    (0.62, 0.02),
                    (0.18, 0.18),
                    (0.1, 0.62),
                    (0.45, 0.94),
                    (0.92, 0.78),
                ]);
                self.curve(&[(0.92, 0.78), (0.52, 0.72), (0.36, 0.4), (0.62, 0.02)]);
            }
            _ => {
                let point = |i: i32| {
                    let t = f64::from(i) / 40.;
                    let (turn, r) = (t * 2.6 * TAU, 0.04 + 0.44 * t);
                    (0.5 + r * turn.cos(), 0.5 + r * turn.sin())
                };
                self.curve(&(0..=40).map(point).collect::<Vec<_>>());
            }
        }
    }
}

fn svg(side: f64, paths: &str) -> String {
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{side}" height="{side}">{paths}</svg>"##
    )
}

fn stroke(path: &str, width: f64) -> String {
    format!(
        r##"<path d="{path}" fill="none" stroke="#000" stroke-width="{width:.2}" stroke-linecap="round" stroke-linejoin="round"/>"##
    )
}

fn is_size(side: f64) -> bool {
    side > 4. && side <= MOST
}

/// What fills a stamp's card, in a square of `side`. Nothing where it would be too small to see.
pub fn stamp_card(side: f32) -> Option<String> {
    let side = f64::from(side);
    let card = is_size(side).then(|| Card::new(side))?;
    let mut lines = Lines {
        card: &card,
        text: String::new(),
    };
    lines.curve(&card_edge(side, false));
    let path = format!(r##"<path d="{}Z" fill="#000"/>"##, lines.text);
    Some(svg(side, &path))
}

/// The lines of a stamp: its card's edge, and the drawing of that name on it. (One that isn't known is a spiral; without a name it is
/// the edge alone, as round a picture.)
pub fn stamp_lines(shape: Option<&str>, side: f32) -> Option<String> {
    let side = f64::from(side);
    let card = is_size(side).then(|| Card::new(side))?;
    let new = || Lines {
        card: &card,
        text: String::new(),
    };
    let mut edge = new();
    edge.curve(&card_edge(side, true));
    let mut paths = stroke(&edge.text, (side / 24.).max(1.));
    if let Some(shape) = shape {
        let size = side - 2. * card.inset();
        let mut art = new();
        Art {
            from: card.inset() + size * 0.2,
            size: size * 0.6,
            seed: SEED + shape.len() as i64,
            salt: 0,
            lines: &mut art,
        }
        .draw(shape);
        paths += &stroke(&art.text, (side / 15.).max(1.1));
    }
    Some(svg(side, &paths))
}

/// Where the picture in a square of `side` shows, 0...1: the card as it is stuck on, for the middle of a pixel.
pub fn stamp_cover(side: f32, x: f32, y: f32) -> f32 {
    let card = Card::new(f64::from(side));
    let half = card.side / 2. - card.inset();
    let (x, y) = card.untouched((f64::from(x), f64::from(y)));
    let radius = card.side * 0.24;
    let out = |v: f64| (v - card.side / 2.).abs() - (half - radius);
    let (dx, dy) = (out(x), out(y));
    let far = dx.max(0.).hypot(dy.max(0.)) + dx.max(dy).min(0.) - radius;
    (0.5 - far).clamp(0., 1.) as f32
}

/// The place in the picture (0...1 of the card) that lies under a point of the square.
pub fn stamp_place(side: f32, x: f32, y: f32) -> (f32, f32) {
    let card = Card::new(f64::from(side));
    let (x, y) = card.untouched((f64::from(x), f64::from(y)));
    let size = card.side - 2. * card.inset();
    let at = |v: f64| ((v - card.inset()) / size) as f32;
    (at(x), at(y))
}

impl Card {
    /// The point as it was before the card was turned.
    fn untouched(&self, (x, y): Point) -> Point {
        let middle = self.side / 2.;
        let (x, y) = (x - middle, y - middle);
        let (sin, cos) = self.turn.sin_cos();
        (middle + x * cos + y * sin, middle - x * sin + y * cos)
    }
}

/// The loop somebody draws round what they picked, in a box of `width` x `height`, with a pen `pen` wide.
pub fn picked_loop(width: f32, height: f32, pen: f32, seed: i64) -> Option<String> {
    let (w, h, pen) = (f64::from(width), f64::from(height), f64::from(pen));
    if !(is_size(w) && is_size(h) && pen > 0.) {
        return None;
    }
    let straight = Card { side: 0., turn: 0. };
    let mut lines = Lines {
        card: &straight,
        text: String::new(),
    };
    let radius = (w / 2. - pen - 1., h / 2. - pen - 1.);
    lines.curve(&ring(
        (w / 2., h / 2.),
        radius,
        seed,
        0.16,
        -4.,
        0.07,
        0.035,
    ));
    let path = stroke(&lines.text, pen);
    Some(format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}">{path}</svg>"##
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_drawing(svg: &str, side: f32) {
        assert!(!svg.contains("NaN") && !svg.contains("inf"), "{svg}");
        let tree = resvg::usvg::Tree::from_str(svg, &resvg::usvg::Options::default()).unwrap();
        assert_eq!(tree.size().width(), side);
        // Nothing of it lies outside of its square, where it would be cut off.
        let bounds = tree.root().abs_stroke_bounding_box();
        let edge = side * 0.03;
        assert!(
            bounds.left() > -edge && bounds.right() < side + edge,
            "{bounds:?}"
        );
        assert!(
            bounds.top() > -edge && bounds.bottom() < side + edge,
            "{bounds:?}"
        );
        assert!(bounds.width() > side * 0.8, "{bounds:?}");
    }

    #[test]
    fn every_stamp_is_drawn_in_every_size() {
        let mut all = std::collections::HashSet::new();
        for side in [14., 16., 18., 21., 26., 44., 88.] {
            is_drawing(&stamp_card(side).unwrap(), side);
            is_drawing(&stamp_lines(None, side).unwrap(), side);
            for shape in SHAPES {
                let svg = stamp_lines(Some(shape), side).unwrap();
                is_drawing(&svg, side);
                assert_eq!(stamp_lines(Some(shape), side).unwrap(), svg);
                assert!(all.insert(svg), "{shape} looks like another one");
            }
        }
    }

    #[test]
    fn odd_sizes_draw_nothing() {
        for side in [0., -3., f32::NAN, f32::INFINITY, 10_000.] {
            assert_eq!(stamp_card(side), None);
            assert_eq!(stamp_lines(Some("star"), side), None);
            assert_eq!(picked_loop(side, 40., 2., 1), None);
        }
    }

    /// The numbers of today's app, worked out from the lines of its pen in Swift (`ScribbleNoise`, `ScribblePen.jitter`) by another program.
    #[test]
    fn the_wobbles_are_the_macs() {
        let near = |a: f64, b: f64| assert!((a - b).abs() < 1e-12, "{a} isn't {b}");
        near(hash(9, 7), -0.910_033_048_580_388_5);
        near(hash(7, 9), -0.209_327_716_487_674_12);
        near(hash(-3, 7), 0.684_585_293_597_492_5);
        near(wobble(3.4, 7), -0.058_976_315_375_822);
        near(Card::new(20.).turn.to_degrees(), -6.820_066_097_160_777);
    }

    /// Something is drawn in the middle of the card for each name; a name that isn't known is a spiral.
    #[test]
    fn each_name_has_its_drawing() {
        let edge = stamp_lines(None, 40.).unwrap();
        for shape in SHAPES {
            let svg = stamp_lines(Some(shape), 40.).unwrap();
            assert!(svg.len() > edge.len() + 100, "{shape} has no lines");
        }
        // (The name's length varies the wobble.)
        assert_eq!(
            stamp_lines(Some("sprung"), 40.),
            stamp_lines(Some("spiral"), 40.)
        );
    }

    #[test]
    fn a_picture_shows_inside_its_card_and_nowhere_else() {
        assert_eq!(stamp_cover(40., 20., 20.), 1.);
        for corner in [(0.5, 0.5), (39.5, 0.5), (0.5, 39.5), (39.5, 39.5)] {
            assert_eq!(stamp_cover(40., corner.0, corner.1), 0.);
        }
        let (x, y) = stamp_place(40., 20., 20.);
        assert!((x - 0.5).abs() < 0.001 && (y - 0.5).abs() < 0.001);
        let (left, _) = stamp_place(40., 2.4, 20.);
        assert!(left.abs() < 0.01, "{left}");
    }

    #[test]
    fn a_loop_goes_round() {
        let svg = picked_loop(48., 48., 2., 3).unwrap();
        let tree = resvg::usvg::Tree::from_str(&svg, &resvg::usvg::Options::default()).unwrap();
        let bounds = tree.root().abs_stroke_bounding_box();
        assert!(
            bounds.width() > 40. && bounds.left() > -0.5 && bounds.right() < 48.5,
            "{bounds:?}"
        );
        assert!(
            bounds.height() > 40. && bounds.top() > -0.5 && bounds.bottom() < 48.5,
            "{bounds:?}"
        );
    }
}
