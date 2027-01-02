//! What Aere's look is drawn with: the pieces its pen lines are put together from, and the font of its titles. No window code: `loft-ui` puts
//! the pieces on the screen (`ink.rs`).
//!
//! A line is never drawn as a path. A path costs GPUI two more pictures as large as the window, one of them with four samples to a pixel, for as
//! long as the window lives. The pieces here are small drawings that are made once and then only placed: turned over for the other corners, and
//! stretched along their length, where stretching doesn't show. However large a box is, it takes the same few pieces.

mod onboarding;
mod stamps;

pub use onboarding::{
    POCKET_EMPTY, POCKET_FILL, POCKET_PICKED, RING_CHOSEN, RING_FILL, RING_PENDING, RING_READY,
    RingLook, onboarding_pocket, onboarding_ring,
};
pub use stamps::{SHAPES, picked_loop, stamp_card, stamp_cover, stamp_lines, stamp_place};

/// The family of [`TITLE_FONT_FILE`], for titles only (bold italic is all there is of it).
pub const TITLE_FONT: &str = "Newsreader";
/// Newsreader Bold Italic at 24 points, made from the variable font (`fonts/Newsreader-OFL.txt`, OFL 1.1).
pub static TITLE_FONT_FILE: &[u8] = include_bytes!("../fonts/Newsreader-BoldItalic.ttf");

/// A small drawing of one colour. Only its cover counts: the colour is given where it is placed.
#[derive(Debug)]
pub struct Piece {
    /// The same name is always the same drawing: what a cache can keep it by.
    pub name: &'static str,
    pub svg: &'static str,
    pub width: f32,
    pub height: f32,
}

/// A piece in its place, in the coordinates of the box it is for.
#[derive(Debug, Clone, Copy)]
pub struct Placed {
    pub piece: &'static Piece,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    /// Turned over, left to right and top to bottom.
    pub flip_x: bool,
    pub flip_y: bool,
}

macro_rules! pieces {
    ($($(#[$doc:meta])* pub $name:ident: $width:literal x $height:literal, $svg:literal;)*) => {
        $($(#[$doc])* pub static $name: Piece = Piece { name: concat!("ink/", stringify!($name)), svg: $svg, width: $width, height: $height };)*
        #[cfg(test)]
        static ALL: &[&Piece] = &[$(&$name),*];
    };
}

/// The middle of the line lies this far inside the box's own edge.
const INSET: f32 = 1.;
/// The middle of the line in an edge piece, which is twice as thick.
const MIDDLE: f32 = 3.;
/// An edge piece is as long as this, and stretched to at most half as much again.
const EDGE: f32 = 320.;
/// A side shorter than this would squeeze the edge's waves into a zigzag.
const SHORT: f32 = 160.;

/// How round a box is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Corners {
    /// A card or the message box.
    Card,
    /// A row in a list.
    Row,
    /// The page in the window's frame.
    Page,
}

impl Corners {
    /// What fills the box is rounded like this to stay under the line.
    pub fn radius(self) -> f32 {
        match self {
            Corners::Card => 15.,
            Corners::Row => 9.,
            Corners::Page => 12.,
        }
    }

    fn pieces(self) -> (&'static Piece, &'static Piece) {
        match self {
            Corners::Card => (&ROUND, &TIGHT),
            Corners::Row => (&ROW_ROUND, &ROW_TIGHT),
            Corners::Page => (&PAGE_ROUND, &PAGE_TIGHT),
        }
    }
}

/// The outline of a box, drawn with one pen. Nothing if the box is too small to have four corners.
pub fn outline(width: f32, height: f32, corners: Corners) -> Vec<Placed> {
    let (round, tight) = corners.pieces();
    let (size, out) = (round.width, MIDDLE - INSET);
    let (right, bottom) = (width + out - size, height + out - size);
    let (across, down) = (right - size + out, bottom - size + out);
    if !(across >= 0. && down >= 0. && across.is_finite() && down.is_finite()) {
        return Vec::new();
    }
    let corner = |piece, x, y, flip_x, flip_y| Placed {
        piece,
        x,
        y,
        width: size,
        height: size,
        flip_x,
        flip_y,
    };
    let mut placed = vec![
        corner(round, -out, -out, false, false),
        corner(tight, right, -out, true, false),
        corner(round, right, bottom, true, true),
        corner(tight, -out, bottom, false, true),
    ];
    let is_page = corners == Corners::Page;
    let (top, below) = match () {
        _ if is_page => (&PAGE_ACROSS, &PAGE_ACROSS),
        _ if across < SHORT => (&BAR, &BAR),
        _ => (&TOP, &BOTTOM),
    };
    for (start, length) in lengths(size - out, across, top.width) {
        let edge = |piece: &'static Piece, y| Placed {
            piece,
            x: start,
            y,
            width: length,
            height: piece.height,
            flip_x: false,
            flip_y: false,
        };
        placed.push(edge(top, -out));
        placed.push(edge(below, height + out - below.height));
    }
    let (left, right) = match () {
        _ if is_page => (&PAGE_DOWN, &PAGE_DOWN),
        _ if down < SHORT => (&STEM, &STEM),
        _ => (&LEFT, &RIGHT),
    };
    for (start, length) in lengths(size - out, down, left.height) {
        let edge = |piece: &'static Piece, x| Placed {
            piece,
            x,
            y: start,
            width: piece.width,
            height: length,
            flip_x: false,
            flip_y: false,
        };
        placed.push(edge(left, -out));
        placed.push(edge(right, width + out - right.width));
    }
    placed
}

/// A pen line down a window, its middle at 0.
pub fn rule(height: f32) -> Vec<Placed> {
    lengths(0., height, EDGE)
        .map(|(y, height)| Placed {
            piece: &RULE,
            x: -MIDDLE,
            y,
            width: RULE.width,
            height,
            flip_x: false,
            flip_y: false,
        })
        .collect()
}

/// Even waves from left to right, their middle at 4.
pub fn ripples(width: f32) -> Vec<Placed> {
    lengths(0., width, RIPPLE.width)
        .map(|(x, width)| Placed {
            piece: &RIPPLE,
            x,
            y: 0.,
            width,
            height: RIPPLE.height,
            flip_x: false,
            flip_y: false,
        })
        .collect()
}

/// The dots of a sheet of paper, from its upper left on. They reach beyond a sheet that isn't a whole number of [`PAPER`]s large: cut them off
/// there.
pub fn dots(width: f32, height: f32) -> Vec<Placed> {
    // A window is never this large; a number that isn't one draws nothing.
    let count = |total: f32, own: f32| match total > 0. && total < 20_000. {
        true => (total / own).ceil() as u32,
        false => 0,
    };
    let (across, down) = (count(width, PAPER.width), count(height, PAPER.height));
    (0..down)
        .flat_map(|row| (0..across).map(move |column| (row, column)))
        .map(|(row, column)| Placed {
            piece: &PAPER,
            x: column as f32 * PAPER.width,
            y: row as f32 * PAPER.height,
            width: PAPER.width,
            height: PAPER.height,
            flip_x: false,
            flip_y: false,
        })
        .collect()
}

/// `total` cut into pieces of a drawing `own` long. They are squeezed, never stretched: where a stretched one reaches beyond its own length,
/// GPUI thinks it out of sight once the rest is.
fn lengths(start: f32, total: f32, own: f32) -> impl Iterator<Item = (f32, f32)> {
    // A window is never this large; a number that isn't one draws nothing.
    let count = if total > 0. && total < 100_000. {
        (total / own).ceil()
    } else {
        0.
    };
    let length = total / count.max(1.);
    (0..count as u32).map(move |at| (start + at as f32 * length, length))
}

pieces! {
    /// A box's upper edge.
    pub TOP: 320.0 x 6.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="320" height="6"><path d="M-8 3Q0 3 5 2.81Q10 2.63 15 2.46Q20 2.3 25 2.26Q30 2.23 35 2.24Q40 2.26 45 2.29Q50 2.31 55 2.39Q60 2.47 65 2.57Q70 2.66 75 2.72Q80 2.78 85 2.8Q90 2.83 95 2.9Q100 2.98 105 3.07Q110 3.17 115 3.24Q120 3.32 125 3.32Q130 3.32 135 3.2Q140 3.08 145 2.9Q150 2.72 155 2.57Q160 2.41 165 2.36Q170 2.31 175 2.31Q180 2.3 185 2.3Q190 2.29 195 2.28Q200 2.27 205 2.27Q210 2.26 215 2.28Q220 2.3 225 2.33Q230 2.37 235 2.41Q240 2.45 245 2.47Q250 2.49 255 2.54Q260 2.59 265 2.73Q270 2.88 275 3.06Q280 3.23 285 3.35Q290 3.46 295 3.41Q300 3.35 305 3.2Q310 3.05 315 3.02Q320 3 328 3" fill="none" stroke="#000" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
    /// Its lower edge.
    pub BOTTOM: 320.0 x 6.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="320" height="6"><path d="M-8 3Q0 3 5 2.93Q10 2.87 15 2.99Q20 3.11 25 3.35Q30 3.6 35 3.74Q40 3.87 45 3.8Q50 3.73 55 3.49Q60 3.25 65 2.98Q70 2.7 75 2.52Q80 2.33 85 2.34Q90 2.35 95 2.5Q100 2.65 105 2.84Q110 3.03 115 3.18Q120 3.33 125 3.34Q130 3.36 135 3.22Q140 3.08 145 2.88Q150 2.68 155 2.5Q160 2.32 165 2.27Q170 2.21 175 2.24Q180 2.27 185 2.32Q190 2.38 195 2.43Q200 2.48 205 2.5Q210 2.52 215 2.62Q220 2.72 225 2.95Q230 3.18 235 3.42Q240 3.67 245 3.8Q250 3.94 255 3.87Q260 3.81 265 3.58Q270 3.36 275 3.1Q280 2.84 285 2.66Q290 2.49 295 2.53Q300 2.58 305 2.73Q310 2.88 315 2.94Q320 3 328 3" fill="none" stroke="#000" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
    /// Its left edge.
    pub LEFT: 6.0 x 320.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="6" height="320"><path d="M-8 3Q0 3 5 2.93Q10 2.87 15 2.99Q20 3.11 25 3.35Q30 3.6 35 3.74Q40 3.87 45 3.8Q50 3.73 55 3.49Q60 3.25 65 2.98Q70 2.7 75 2.52Q80 2.33 85 2.34Q90 2.35 95 2.5Q100 2.65 105 2.84Q110 3.03 115 3.18Q120 3.33 125 3.34Q130 3.36 135 3.22Q140 3.08 145 2.88Q150 2.68 155 2.5Q160 2.32 165 2.27Q170 2.21 175 2.24Q180 2.27 185 2.32Q190 2.38 195 2.43Q200 2.48 205 2.5Q210 2.52 215 2.62Q220 2.72 225 2.95Q230 3.18 235 3.42Q240 3.67 245 3.8Q250 3.94 255 3.87Q260 3.81 265 3.58Q270 3.36 275 3.1Q280 2.84 285 2.66Q290 2.49 295 2.53Q300 2.58 305 2.73Q310 2.88 315 2.94Q320 3 328 3" fill="none" stroke="#000" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" transform="matrix(0 1 1 0 0 0)"/></svg>"##;
    /// The side of a box as low as a row.
    pub STEM: 6.0 x 40.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="6" height="40"><path d="M3 -8Q3 0 2.86 7Q2.7 14 2.8 21Q2.95 32 3 40L3 48" fill="none" stroke="#000" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
    /// Its right edge.
    pub RIGHT: 6.0 x 320.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="6" height="320"><path d="M-8 3Q0 3 5 2.81Q10 2.63 15 2.46Q20 2.3 25 2.26Q30 2.23 35 2.24Q40 2.26 45 2.29Q50 2.31 55 2.39Q60 2.47 65 2.57Q70 2.66 75 2.72Q80 2.78 85 2.8Q90 2.83 95 2.9Q100 2.98 105 3.07Q110 3.17 115 3.24Q120 3.32 125 3.32Q130 3.32 135 3.2Q140 3.08 145 2.9Q150 2.72 155 2.57Q160 2.41 165 2.36Q170 2.31 175 2.31Q180 2.3 185 2.3Q190 2.29 195 2.28Q200 2.27 205 2.27Q210 2.26 215 2.28Q220 2.3 225 2.33Q230 2.37 235 2.41Q240 2.45 245 2.47Q250 2.49 255 2.54Q260 2.59 265 2.73Q270 2.88 275 3.06Q280 3.23 285 3.35Q290 3.46 295 3.41Q300 3.35 305 3.2Q310 3.05 315 3.02Q320 3 328 3" fill="none" stroke="#000" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" transform="matrix(0 1 1 0 0 0)"/></svg>"##;
    /// A line down the window.
    pub RULE: 6.0 x 320.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="6" height="320"><path d="M-8 3Q0 3 5.93 2.97Q11.85 2.94 17.78 2.86Q23.7 2.79 29.63 2.75Q35.56 2.71 41.48 2.7Q47.41 2.68 53.33 2.62Q59.26 2.57 65.19 2.46Q71.11 2.35 77.04 2.25Q82.96 2.16 88.89 2.14Q94.81 2.12 100.74 2.32Q106.67 2.53 112.59 2.87Q118.52 3.21 124.44 3.5Q130.37 3.78 136.3 3.82Q142.22 3.87 148.15 3.59Q154.07 3.31 160 2.91Q165.93 2.5 171.85 2.19Q177.78 1.87 183.7 1.85Q189.63 1.82 195.56 1.99Q201.48 2.17 207.41 2.4Q213.33 2.64 219.26 2.8Q225.19 2.97 231.11 3.02Q237.04 3.07 242.96 3.22Q248.89 3.37 254.81 3.56Q260.74 3.74 266.67 3.86Q272.59 3.98 278.52 3.9Q284.44 3.81 290.37 3.48Q296.3 3.15 302.22 2.93Q308.15 2.7 314.07 2.85Q320 3 328 3" fill="none" stroke="#000" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" transform="matrix(0 1 1 0 0 0)"/></svg>"##;
    /// A box's corner, upper left. The others are this one turned over.
    pub ROUND: 22.0 x 22.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="22" height="22"><path d="M3 28Q3 22 3 20.5Q3 19 3.21 16.91Q3.41 14.82 4.18 12.86Q4.95 10.89 6.26 9.23Q7.56 7.56 9.31 6.41Q11.07 5.26 12.97 4.44Q14.88 3.63 16.94 3.31Q19 3 20.5 3Q22 3 28 3" fill="none" stroke="#000" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
    /// The same, drawn a little tighter.
    pub TIGHT: 22.0 x 22.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="22" height="22"><path d="M3 28Q3 22 3 20Q3 18 3 17.5Q3 17 3.09 15.15Q3.17 13.3 3.98 11.62Q4.79 9.95 6.06 8.64Q7.32 7.32 8.73 6.22Q10.15 5.13 11.77 4.32Q13.38 3.5 15.19 3.25Q17 3 17.5 3Q18 3 20 3Q22 3 28 3" fill="none" stroke="#000" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
    /// A row's corner.
    pub ROW_ROUND: 14.0 x 14.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="14" height="14"><path d="M3 20Q3 14 3 13.25Q3 12.5 3.17 11.27Q3.34 10.05 3.81 8.9Q4.28 7.76 5.06 6.8Q5.84 5.84 6.78 5.03Q7.72 4.22 8.87 3.74Q10.02 3.25 11.26 3.12Q12.5 3 13.25 3Q14 3 20 3" fill="none" stroke="#000" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
    /// The same, drawn a little tighter.
    pub ROW_TIGHT: 14.0 x 14.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="14" height="14"><path d="M3 20Q3 14 3 12.5Q3 11 3.26 10Q3.52 9 3.89 8.05Q4.25 7.1 4.82 6.25Q5.4 5.4 6.25 4.83Q7.11 4.27 8.06 3.9Q9 3.54 10 3.27Q11 3 12.5 3Q14 3 20 3" fill="none" stroke="#000" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
    /// A long edge that is the window's: the pen was led more calmly.
    pub PAGE_ACROSS: 320.0 x 6.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="320" height="6"><path d="M-8 3L0 3C30 3 55 2.55 95 2.6S165 3.4 205 3.35S285 3 320 3L328 3" fill="none" stroke="#000" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
    /// The same, down.
    pub PAGE_DOWN: 6.0 x 320.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="6" height="320"><path d="M-8 3L0 3C30 3 55 2.55 95 2.6S165 3.4 205 3.35S285 3 320 3L328 3" fill="none" stroke="#000" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" transform="matrix(0 1 1 0 0 0)"/></svg>"##;
    /// The upper or lower side of a box as narrow as a button.
    pub BAR: 40.0 x 6.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="6"><path d="M-8 3Q0 3 7 2.86Q14 2.7 21 2.8Q32 2.95 40 3L48 3" fill="none" stroke="#000" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
    /// The page's corner in the window's frame.
    pub PAGE_ROUND: 18.0 x 18.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="18" height="18"><path d="M3 24L3 14Q3 11.8 3.84 9.79Q4.68 7.77 6.22 6.22Q7.77 4.68 9.79 3.84Q11.8 3 14 3L24 3" fill="none" stroke="#000" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
    /// The same, drawn a little tighter.
    pub PAGE_TIGHT: 18.0 x 18.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="18" height="18"><path d="M3 24L3 13Q3 11 3.76 9.17Q4.52 7.34 5.93 5.93Q7.34 4.52 9.17 3.76Q11 3 13 3L24 3" fill="none" stroke="#000" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
    /// What is outside of a page's corner, upper left: lies over whatever has none of its own.
    pub NOTCH: 12.0 x 12.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="12"><path d="M0 0H12A12 12 0 0 0 0 12Z"/></svg>"##;
    /// The same with a shadow falling on it, turned as [`NOTCH`] is.
    pub NOTCH_SHADE: 12.0 x 12.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="12"><path d="M0 0h1.5v1.5h-1.5zM3 0h1.5v1.5h-1.5zM6 0h1.5v1.5h-1.5zM9 0h1.5v1.5h-1.5zM1.5 1.5h1.5v1.5h-1.5zM4.5 1.5h1.5v1.5h-1.5zM0 3h1.5v1.5h-1.5zM3 3h1.5v1.5h-1.5zM1.5 4.5h1.5v1.5h-1.5zM0 6h1.5v1.5h-1.5zM0 9h1.5v1.5h-1.5z"/></svg>"##;
    /// Dotted paper: eight rows of fourteen.
    pub PAPER: 252.0 x 144.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="252" height="144"><path d="M9 9H252M9 27H252M9 45H252M9 63H252M9 81H252M9 99H252M9 117H252M9 135H252" fill="none" stroke="#000" stroke-width="1.6" stroke-linecap="round" stroke-dasharray="0.01 17.99"/></svg>"##;
    /// One of the window's three buttons.
    pub BUTTON: 14.0 x 14.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="14" height="14"><path d="M7.4 1.3Q10 1.4 11.5 3.3Q13 5.3 12.7 7.6Q12.4 10 10.6 11.5Q8.8 12.9 6.5 12.7Q4.1 12.5 2.6 10.6Q1.1 8.7 1.3 6.4Q1.6 4 3.4 2.6Q5.2 1.1 7.9 1.4" fill="none" stroke="#000" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
    /// Close.
    pub CLOSE: 14.0 x 14.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="14" height="14"><path d="M4.7 4.6Q6.9 7.1 9.4 9.4M9.3 4.7Q7.1 6.9 4.6 9.3" fill="none" stroke="#000" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
    /// Put it into the Dock.
    pub MINIMIZE: 14.0 x 14.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="14" height="14"><path d="M4.4 7.1Q7 6.8 9.6 7" fill="none" stroke="#000" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
    /// As large as it wants to be.
    pub ZOOM: 14.0 x 14.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="14" height="14"><path d="M7.1 4.4Q6.9 7 7 9.6M4.4 7Q7 7.1 9.6 6.9" fill="none" stroke="#000" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
    /// The red stroke under a title.
    pub PEN: 160.0 x 8.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="160" height="8"><path d="M2 4.6C40 2.8 84 5.2 158 2.9" fill="none" stroke="#000" stroke-width="2.3" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
    /// Wet ink: two waves of 24, to be moved along under a mask 24 narrower.
    pub WAVE: 84.0 x 16.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="84" height="16"><path d="M-6 12.2Q-3 10.97 -1.5 9.48Q0 8 1.5 6.52Q3 5.03 4.5 4.42Q6 3.8 7.5 4.42Q9 5.03 10.5 6.52Q12 8 13.5 9.48Q15 10.97 16.5 11.58Q18 12.2 19.5 11.58Q21 10.97 22.5 9.48Q24 8 25.5 6.52Q27 5.03 28.5 4.42Q30 3.8 31.5 4.42Q33 5.03 34.5 6.52Q36 8 37.5 9.48Q39 10.97 40.5 11.58Q42 12.2 43.5 11.58Q45 10.97 46.5 9.48Q48 8 49.5 6.52Q51 5.03 52.5 4.42Q54 3.8 55.5 4.42Q57 5.03 58.5 6.52Q60 8 61.5 9.48Q63 10.97 64.5 11.58Q66 12.2 67.5 11.58Q69 10.97 70.5 9.48Q72 8 73.5 6.52Q75 5.03 76.5 4.42Q78 3.8 79.5 4.42Q81 5.03 82.5 6.52Q84 8 85.5 9.48Q87 10.97 90 12.2" fill="none" stroke="#000" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
    /// A stroke of wet ink with its drop: at work.
    pub WORKING: 20.0 x 10.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10"><path d="M1.2 6.5C3 1.5 5 1.5 7 5s4 3.5 6 0 2.5-3 3.5-1.5" fill="none" stroke="#000" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/><circle cx="17.5" cy="4.5" r="1.9"/></svg>"##;
    /// From the agent that stopped to the one that goes on.
    pub SWITCH: 34.0 x 14.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="34" height="14"><path d="M2 8.5C7 3 10 4 13 7.5s6 3.5 9.5 0c2-2 4-1.5 9-.5M27.5 3.5L31.8 7 27.3 11" fill="none" stroke="#000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
    /// One wave of the line beside "New".
    pub RIPPLE: 14.0 x 8.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="14" height="8"><path d="M-7 4Q-3.5 8 0 4Q3.5 0 7 4Q10.5 8 14 4Q17.5 0 21 4" fill="none" stroke="#000" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
    /// Down and out to a thread. The line goes on from its middle.
    pub HOOK_OUT: 14.0 x 20.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="14" height="20"><path d="M1.5 1.5L1.5 6C1.5 8.5 3 10 5.5 10L12.5 10M9.5 7L12.5 10 9.5 13" fill="none" stroke="#000" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
    /// Curved ink tether from a sent reply excerpt down into its user bubble (`a9` Option A).
    pub TETHER: 24.0 x 25.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="25"><path d="M2.2 7.2C12.2 6.5 17.8 9.6 18.2 23.6" fill="none" stroke="#000" stroke-width="1.65" stroke-linecap="round"/><path d="M5.6 4.4L1.8 7.3L5.3 10.2" fill="none" stroke="#000" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
    /// Dashed muted tether for a sent reply whose target message was trimmed or deleted.
    pub TETHER_TRIMMED: 24.0 x 25.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="25"><path d="M2.2 7.2C12.2 6.5 17.8 9.6 18.2 23.6" fill="none" stroke="#000" stroke-width="1.5" stroke-linecap="round" stroke-dasharray="2.5 3.5"/></svg>"##;
    /// Up from one.
    pub HOOK_IN: 14.0 x 20.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="14" height="20"><path d="M1.5 18.5L1.5 14C1.5 11.5 3 10 5.5 10L12.5 10" fill="none" stroke="#000" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
    /// A small sheet with a folded corner and two written lines.
    pub NOTE: 20.0 x 18.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="18"><g fill="none" stroke="#000" stroke-linecap="round" stroke-linejoin="round" transform="matrix(.9945 -.1045 .1045 .9945 10 9)"><path d="M-8 -6L4.4 -6 8 -2.4 8 6 -8 6Z" stroke-width="1.4"/><path d="M-4.5 -1L3.5 -1M-4.5 2.4L1.6 2.4" stroke-width="1.1"/></g></svg>"##;
    /// The mark in the red stamp.
    pub BANG: 17.0 x 17.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="17" height="17"><path d="M8.5 4.6V9M8.5 12.2v.1" fill="none" stroke="#000" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
    /// The check in a round mark.
    pub CHECK: 18.0 x 18.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="18" height="18"><path d="M5.5 9.2L7.9 11.8L12.5 6.4" fill="none" stroke="#000" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
    /// A round mark's own line: done, and yours to look at.
    pub RING: 18.0 x 18.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="18" height="18"><circle cx="9" cy="9" r="7.2" fill="none" stroke="#000" stroke-width="1.8"/></svg>"##;
    /// Stop, wherever something can be stopped: a loop drawn by hand.
    pub STOP: 34.0 x 34.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="34" height="34"><path d="M12.21 2.87Q14.93 2.16 16.34 2.08Q17.75 2 19.15 2.2Q20.55 2.4 21.88 2.87Q23.22 3.33 24.44 4.04Q25.67 4.74 26.75 5.65Q27.83 6.57 28.73 7.66Q29.63 8.75 30.33 10Q31.03 11.24 31.49 12.59Q31.95 13.95 32.15 15.38Q32.34 16.8 32.26 18.25Q32.17 19.69 31.79 21.09Q31.41 22.49 30.75 23.78Q30.09 25.07 29.18 26.2Q28.28 27.32 27.18 28.25Q26.08 29.17 24.84 29.86Q23.59 30.55 22.25 31.01Q20.91 31.46 19.52 31.68Q18.13 31.9 16.72 31.87Q15.32 31.85 13.93 31.58Q12.55 31.32 11.23 30.81Q9.91 30.3 8.7 29.55Q7.49 28.8 6.45 27.82Q5.4 26.85 4.56 25.68Q3.73 24.52 3.14 23.21Q2.54 21.9 2.22 20.5Q1.89 19.11 1.83 17.67Q1.77 16.24 1.97 14.82Q2.17 13.39 2.62 12.03Q3.07 10.66 3.76 9.39Q4.44 8.12 5.35 6.99Q6.26 5.85 7.37 4.9Q8.48 3.95 9.76 3.22Q11.04 2.5 12.45 2.05Q13.86 1.6 15.33 1.44Q16.8 1.29 18.27 1.43" fill="none" stroke="#000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
    /// The same, dotted: nothing goes on there.
    pub DOTS: 18.0 x 18.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="18" height="18"><circle cx="9" cy="9" r="7" fill="none" stroke="#000" stroke-width="1.6" stroke-linecap="round" stroke-dasharray="1.6 3"/></svg>"##;
    /// Where a branch leaves the line down from a row's mark.
    pub TURN: 8.0 x 8.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><path d="M0.7 0Q0.7 7.3 8 7.3" fill="none" stroke="#000" stroke-width="1.4" stroke-linejoin="round"/></svg>"##;
    /// Wet ink, big and still: nobody is at work yet.
    pub TRAIL: 60.0 x 28.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="60" height="28"><path d="M2.00 10.45L4.33 13.22L6.67 16.06L9.00 18.71L11.33 20.89L13.67 22.40L16.00 23.09L18.33 22.88L20.67 21.81L23.00 19.97L25.33 17.55L27.67 14.78L30.00 11.94L32.33 9.29L34.67 7.11L37.00 5.60L39.33 4.91L41.67 5.12L44.00 6.19L46.33 8.03L48.67 10.45L51.00 13.22L53.33 16.06L55.67 18.71L58.00 20.89" fill="none" stroke="#000" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
    /// Three lines, each shorter than the one above: a list that is narrowed.
    pub FEWER: 18.0 x 14.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="18" height="14"><path d="M2 2.5L16 2.8M4.5 7L13.5 7.3M7 11.5L11 11.8" fill="none" stroke="#000" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
    /// A branch, and what comes of it.
    pub BRANCH: 14.0 x 14.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="14" height="14"><path d="M2.7 4.4V9.6M11.3 5.4Q11.3 9 2.7 9" fill="none" stroke="#000" stroke-width="1.3" stroke-linecap="round"/><circle cx="2.7" cy="2.7" r="1.7" fill="none" stroke="#000" stroke-width="1.3"/><circle cx="2.7" cy="11.3" r="1.7" fill="none" stroke="#000" stroke-width="1.3"/><circle cx="11.3" cy="3.7" r="1.7" fill="none" stroke="#000" stroke-width="1.3"/></svg>"##;
    /// A pull request comes down into another line.
    pub PULL: 14.0 x 14.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="14" height="14"><path d="M2.7 4.4V9.6M11.3 9.6V3H7" fill="none" stroke="#000" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/><circle cx="2.7" cy="2.7" r="1.7" fill="none" stroke="#000" stroke-width="1.3"/><circle cx="2.7" cy="11.3" r="1.7" fill="none" stroke="#000" stroke-width="1.3"/><circle cx="11.3" cy="11.3" r="1.7" fill="none" stroke="#000" stroke-width="1.3"/></svg>"##;
    /// After words that fold what is under them.
    pub UNFOLDED: 12.0 x 12.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="12"><path d="M2 4.2L6 8.2L10 4.2" fill="none" stroke="#000" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
    /// The same, with it folded.
    pub FOLDED: 12.0 x 12.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="12"><path d="M4 2L8 6L4 10" fill="none" stroke="#000" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
    /// It goes.
    pub BIN: 12.0 x 14.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="14"><path d="M1.1 3.4Q6 2.9 10.9 3.3M4.1 3Q4 1.2 6 1.2T7.9 3M2.2 3.5Q2.5 8 2.9 11.6Q3.1 12.9 4.4 12.9Q6 13.1 7.7 12.9Q9 12.8 9.1 11.5Q9.6 8 9.8 3.5M4.8 5.8L5 10.4M7.2 5.8L7 10.4" fill="none" stroke="#000" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
    /// It stays.
    pub KEPT: 12.0 x 12.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="12"><path d="M1.6 6.6Q3.2 7.8 4.4 9.9Q6.6 5.2 10.5 2.2" fill="none" stroke="#000" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
    /// Look here first: a triangle with its mark.
    pub CAREFUL: 16.0 x 16.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><path d="M7 2.4Q8 .9 9 2.4L14.7 12.6Q15.4 14.1 13.8 14.2Q8 14.5 2.2 14.2Q.6 14.1 1.3 12.6ZM8 6L8 9.4M8 11.7v.1" fill="none" stroke="#000" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
    /// Make a new one.
    pub PLUS: 16.0 x 16.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><path d="M8.2 2.1Q7.8 5 8 8T7.9 13.9M2.1 7.8Q5 8.2 8 8T13.9 8.1" fill="none" stroke="#000" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
    /// A shell: where to type, and what is typed.
    pub TERMINAL: 16.0 x 16.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><path d="M2.4 3.1Q5 5.4 7 7.9Q4.9 10.3 2.6 12.6M8.6 13Q11 12.8 13.7 13" fill="none" stroke="#000" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
    /// More is below.
    pub CHEVRON_DOWN: 14.0 x 14.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="14" height="14"><path d="M3 5.1Q5.1 6.9 7 9Q8.8 7.1 11 4.9" fill="none" stroke="#000" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
    /// All of it is there.
    pub CHEVRON_UP: 14.0 x 14.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="14" height="14"><path d="M3 9.1Q5.1 6.9 7 5Q8.8 7.1 11 8.9" fill="none" stroke="#000" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
    /// Folded away.
    pub CHEVRON_RIGHT: 14.0 x 14.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="14" height="14"><path d="M5.1 3Q6.9 5.1 9 7Q7.1 8.8 4.9 11" fill="none" stroke="#000" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
    /// A sheet over another: what was made.
    pub SHEETS: 16.0 x 16.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><path d="M5.4 4.9Q5.2 1.6 6.4 1.4Q10 1 13.6 1.4Q14.8 1.6 14.8 3Q15 6 14.7 9.4Q14.6 10.7 11.4 10.7M2.4 5.2Q6 4.7 9.9 5.1Q11.2 5.2 11.3 6.6Q11.5 10 11.2 13.2Q11.1 14.6 9.8 14.7Q6 15 2.4 14.7Q1.2 14.6 1.1 13.3Q.8 10 1.1 6.6Q1.2 5.3 2.4 5.2ZM3.8 8.6L8.5 8.5M3.8 11.4L7 11.4" fill="none" stroke="#000" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
    /// A box with its lid: put away.
    pub BOX: 16.0 x 16.0,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><path d="M4 2.1Q8 1.9 12.1 2Q14.9 2.2 14.9 5Q15.1 8 15 11Q14.8 13.9 12 14Q8 14.2 3.9 14Q1.1 13.8 1 11Q.9 8 1 4.9Q1.2 2.2 4 2.1ZM1.2 6.1Q8 5.8 14.8 6" fill="none" stroke="#000" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
}

#[cfg(test)]
mod tests {
    use super::*;
    use resvg::usvg;

    /// Every piece is a drawing of the size it says, and says something of its own.
    #[test]
    fn pieces_are_drawings() {
        for (at, piece) in ALL.iter().enumerate() {
            let tree = usvg::Tree::from_str(piece.svg, &usvg::Options::default())
                .unwrap_or_else(|e| panic!("{}: {e}", piece.name));
            assert_eq!(
                (tree.size().width(), tree.size().height()),
                (piece.width, piece.height),
                "{}",
                piece.name
            );
            assert!(
                !tree.root().children().is_empty(),
                "{} draws nothing",
                piece.name
            );
            assert!(
                ALL[..at]
                    .iter()
                    .all(|other| other.name != piece.name && other.svg != piece.svg),
                "{} is there twice",
                piece.name
            );
        }
    }

    /// The line goes all the way round: each piece begins where another ends, whatever the size of the box.
    #[test]
    fn an_outline_has_no_gaps() {
        for corners in [Corners::Card, Corners::Row, Corners::Page] {
            for (width, height) in [
                (226., 34.),
                (40., 40.),
                (760., 104.),
                (479., 81.),
                (481., 900.),
                (3000.5, 33.3),
            ] {
                // A row may be lower than a card can be.
                if corners != Corners::Row && height < 40. {
                    continue;
                }
                let placed = outline(width, height, corners);
                assert!(placed.len() >= 4, "{width} x {height}");
                let along = |upright: bool, near: f32| {
                    let mut spans: Vec<_> = placed
                        .iter()
                        .map(|p| {
                            if upright {
                                (p.x, p.x + p.width, p.y, p.y + p.height)
                            } else {
                                (p.y, p.y + p.height, p.x, p.x + p.width)
                            }
                        })
                        .filter(|(from, to, ..)| *from <= near && near <= *to)
                        .map(|(_, _, from, to)| (from, to))
                        .collect();
                    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
                    spans
                };
                for (upright, near, length) in [
                    (true, INSET, height),
                    (true, width - INSET, height),
                    (false, INSET, width),
                    (false, height - INSET, width),
                ] {
                    let spans = along(upright, near);
                    assert!(
                        spans[0].0 <= 0. && spans.last().unwrap().1 >= length,
                        "{width} x {height}: {spans:?}"
                    );
                    for pair in spans.windows(2) {
                        assert!(
                            (pair[0].1 - pair[1].0).abs() < 0.01,
                            "{width} x {height}: {spans:?}"
                        );
                    }
                }
            }
        }
    }

    /// The four corners are the same drawing turned the right way: each keeps its open side towards the box's middle.
    #[test]
    fn corners_are_turned_outwards() {
        for piece in &outline(300., 100., Corners::Card)[..4] {
            assert_eq!(piece.flip_x, piece.x > 150.);
            assert_eq!(piece.flip_y, piece.y > 50.);
        }
    }

    /// The waves of a long side, squeezed into a row's height, are a zigzag.
    #[test]
    fn a_row_has_plain_sides() {
        let sides = |height| {
            let mut placed = outline(226., height, Corners::Row);
            placed.retain(|p| p.piece.width == LEFT.width);
            placed
        };
        assert!(sides(34.).iter().all(|p| p.piece.name == STEM.name));
        assert!(sides(300.).iter().all(|p| p.piece.name != STEM.name));
        assert_eq!((sides(34.).len(), sides(300.).len()), (2, 2));
    }

    /// So are the upper and lower side of a box as narrow as a button.
    #[test]
    fn a_button_has_plain_edges() {
        let edges = |width: f32, piece: &Piece| {
            let placed = outline(width, 44., Corners::Row);
            placed.iter().filter(|p| p.piece.name == piece.name).count()
        };
        assert_eq!((edges(44., &BAR), edges(44., &TOP)), (2, 0));
        assert_eq!(edges(300., &BAR), 0);
        assert!(edges(300., &TOP) > 0);
    }

    #[test]
    fn pieces_are_never_stretched() {
        for total in 1..4000 {
            let all: Vec<_> = lengths(0., total as f32, EDGE).collect();
            assert!(all.iter().all(|(_, length)| *length <= EDGE), "{total}");
            assert!(
                (all.iter().map(|(_, length)| length).sum::<f32>() - total as f32).abs() < 0.1,
                "{total}"
            );
        }
    }

    /// A box that isn't laid out yet, or is squeezed to nothing, draws nothing and doesn't panic.
    #[test]
    fn odd_sizes_draw_nothing() {
        for size in [0., 5., -40., f32::NAN, f32::INFINITY] {
            assert!(outline(size, 100., Corners::Card).is_empty(), "{size}");
            assert!(outline(100., size, Corners::Row).is_empty(), "{size}");
        }
        for height in [0., -1., f32::NAN, f32::INFINITY] {
            assert!(rule(height).is_empty(), "{height}");
        }
    }

    /// A dot stands every 18 points, over the seams between the pieces too, and none is missing before the sheet ends.
    #[test]
    fn dots_go_on_from_piece_to_piece() {
        let tree = usvg::Tree::from_str(PAPER.svg, &usvg::Options::default()).unwrap();
        let mut pixels = resvg::tiny_skia::Pixmap::new(252, 144).unwrap();
        resvg::render(&tree, Default::default(), &mut pixels.as_mut());
        let is_ink = |x: u32, y: u32| pixels.pixel(x, y).unwrap().alpha() > 100;
        for y in 0..144 {
            for x in 0..252 {
                let is_dot = |v: u32| v % 18 == 8 || v % 18 == 9;
                assert_eq!(is_ink(x, y), is_dot(x) && is_dot(y), "{x}, {y}");
            }
        }
        assert_eq!((PAPER.width % 18., PAPER.height % 18.), (0., 0.));
        let placed = dots(260., 820.);
        assert_eq!(placed.len(), 2 * 6);
        let at: std::collections::HashSet<_> = (placed.iter())
            .map(|p| (p.x as i32 / 252, p.y as i32 / 144))
            .collect();
        assert_eq!(at.len(), placed.len(), "each has a place of its own");
        let last = placed.last().unwrap();
        assert!(last.x + last.width >= 260. && last.y + last.height >= 820.);
        for size in [0., -4., f32::NAN, f32::INFINITY] {
            assert!(dots(size, 100.).is_empty() && dots(100., size).is_empty());
        }
    }

    #[test]
    fn the_title_font_is_a_font() {
        assert_eq!(&TITLE_FONT_FILE[..4], [0, 1, 0, 0]);
        // Its name, as the file spells it (UTF-16).
        let name: Vec<u8> = TITLE_FONT
            .encode_utf16()
            .flat_map(u16::to_be_bytes)
            .collect();
        assert!(TITLE_FONT_FILE.windows(name.len()).any(|part| part == name));
    }
}
