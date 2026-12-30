//! The window's frame, as today's Aere has it: an edge of paper all round, in it the sidebar on dotted paper and the page as a sheet of its own,
//! with a pen line round it and a hard, checkered shadow.
//!
//! It is painted in two goes, under what is in the window and over it: GPUI cuts nothing off round, so what reaches into the page's corners is
//! covered there again. Nothing in it moves by itself, and nothing in it is a path (see `ink.rs`).

use crate::ink;
use crate::theme::Palette;
use aere_ink::{Corners, NOTCH, NOTCH_SHADE, Piece, Placed};
use gpui_kit::{
    AnyElement, Background, Bounds, ContentMask, Corners as Radii, Hsla, IntoElement as _, Pixels,
    Window, checkerboard, point, px, quad, size, transparent_black,
};

/// How wide the edge is.
pub(crate) const EDGE: f32 = 8.;
/// How far the page's shadow falls.
const SHADE: f32 = 4.;
/// How wide a pen line is.
const LINE: f32 = 1.75;

fn fill(bounds: Bounds<Pixels>, radii: Radii<Pixels>, with: Background, window: &mut Window) {
    let clear = transparent_black();
    window.paint_quad(quad(bounds, radii, with, px(0.), clear, Default::default()));
}

/// What is inside the edge, and of it the page: what the sidebar leaves.
fn parts(whole: Bounds<Pixels>, sidebar: f32) -> (Bounds<Pixels>, Bounds<Pixels>) {
    let inside = whole.inset(px(EDGE));
    let mut page = inside;
    page.origin.x += px(sidebar);
    page.size.width -= px(sidebar);
    (inside, page)
}

/// Under all of it. `sidebar`: how wide it is just now.
pub(super) fn under(sidebar: f32, p: &Palette) -> AnyElement {
    let (paper, line) = (p.page, p.foreground);
    let dot = line.opacity(if p.dark { 0.117 } else { 0.133 });
    ink::drawn(move |bounds, window, cx| {
        let radius = px(Corners::Page.radius());
        let (inside, page) = parts(bounds, sidebar);
        if sidebar > 0. {
            let round = Radii::all(radius);
            let clear = Default::default();
            window.paint_quad(quad(inside, round, paper, px(LINE), line, clear));
            let mut dotted = inside;
            dotted.size.width = px(sidebar);
            let (width, height) = (sidebar, f32::from(inside.size.height));
            window.with_content_mask(Some(ContentMask { bounds: dotted }), |window| {
                for placed in aere_ink::dots(width, height) {
                    ink::place(inside.origin, &placed, dot, window, cx);
                }
            });
        }
        // Only what shows of the shadow: a strip on the right and one below.
        let checks = checkerboard(line, 1.5);
        let (right, bottom) = (page.right() + px(SHADE), page.bottom() + px(SHADE));
        let strip = radius + px(SHADE);
        let beside = Radii {
            bottom_right: radius,
            ..Default::default()
        };
        let below = Radii {
            bottom_left: radius,
            ..Default::default()
        };
        fill(
            Bounds::from_corners(
                point(right - strip, page.top() + px(SHADE)),
                point(right, bottom),
            ),
            beside,
            checks,
            window,
        );
        fill(
            Bounds::from_corners(
                point(page.left() + px(SHADE), bottom - strip),
                point(right - strip, bottom),
            ),
            below,
            checks,
            window,
        );
        fill(page, Radii::all(radius), paper.into(), window);
    })
    .into_any_element()
}

/// Over all of it: the page's corners and its line.
pub(super) fn over(sidebar: f32, p: &Palette) -> AnyElement {
    let (paper, line, frame) = (p.page, p.foreground, p.frame);
    ink::drawn(move |bounds, window, cx| {
        let (_, page) = parts(bounds, sidebar);
        let round = px(NOTCH.width);
        // Beside the sidebar the page's left corners lie on its paper.
        let is_beside = sidebar >= NOTCH.width;
        let left = if is_beside { paper } else { frame };
        let (right, bottom) = (page.right() - round, page.bottom() - round);
        for (piece, x, y, color) in [
            (&NOTCH, page.left(), page.top(), left),
            (&NOTCH, right, page.top(), frame),
            (&NOTCH, page.left(), bottom, left),
            (&NOTCH, right, bottom, frame),
            (&NOTCH_SHADE, right, bottom, line),
        ] {
            let notch = notch(piece, x == right, y == bottom);
            ink::place(point(x, y), &notch, color, window, cx);
        }
        if is_beside {
            // The line round the sidebar goes on into the page's.
            for y in [page.top(), page.bottom() - px(LINE)] {
                let bounds = Bounds::new(point(page.left(), y), size(round, px(LINE)));
                fill(bounds, Default::default(), Hsla::into(line), window);
            }
        }
        let (width, height) = (f32::from(page.size.width), f32::from(page.size.height));
        for placed in aere_ink::outline(width, height, Corners::Page) {
            ink::place(page.origin, &placed, line, window, cx);
        }
    })
    .into_any_element()
}

fn notch(piece: &'static Piece, flip_x: bool, flip_y: bool) -> Placed {
    Placed {
        piece,
        x: 0.,
        y: 0.,
        width: piece.width,
        height: piece.height,
        flip_x,
        flip_y,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_is_what_the_sidebar_leaves_inside_the_edge() {
        let at = |x: f32, y: f32, width: f32, height: f32| {
            Bounds::new(point(px(x), px(y)), size(px(width), px(height)))
        };
        let whole = at(0., 0., 1000., 700.);
        assert_eq!(parts(whole, 0.).1, at(8., 8., 984., 684.));
        let (inside, page) = parts(whole, 252.);
        assert_eq!(inside, at(8., 8., 984., 684.));
        assert_eq!(page, at(260., 8., 732., 684.));
    }
}
