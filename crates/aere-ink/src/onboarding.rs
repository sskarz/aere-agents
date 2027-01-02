//! Hand-drawn pure-ink SVG pieces for Aere's animated Cue onboarding
//! ("Drawn From Ink"): organic agent rings and the sketched folder pocket.
//! Pure monochrome strokes (tinted to ink or paper at paint time; no red lines).

use crate::{Piece, Placed};

/// Visual state of a spatial hand-drawn ink ring around an agent logo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RingLook {
    Pending,
    Ready,
    Chosen,
}

/// Filled organic circle under a ready/chosen agent ring.
pub static RING_FILL: Piece = Piece {
    name: "ink/onboarding_ring_fill",
    svg: r##"<svg xmlns="http://www.w3.org/2000/svg" width="96" height="96" viewBox="0 0 96 96"><path d="M48 6C73 4 91 22 90 48C91 74 71 91 47 90C21 91 5 72 6 47C5 22 23 7 48 6Z" fill="#000"/></svg>"##,
    width: 96.,
    height: 96.,
};

/// Solid ink organic ring for a ready agent.
pub static RING_READY: Piece = Piece {
    name: "ink/onboarding_ring_ready",
    svg: r##"<svg xmlns="http://www.w3.org/2000/svg" width="96" height="96" viewBox="0 0 96 96"><path d="M48 6C73 4 91 22 90 48C91 74 71 91 47 90C21 91 5 72 6 47C5 22 23 7 48 6Z" fill="none" stroke="#000" stroke-width="2.2" stroke-linecap="round"/></svg>"##,
    width: 96.,
    height: 96.,
};

/// Bolder solid ink organic ring for the currently chosen agent.
pub static RING_CHOSEN: Piece = Piece {
    name: "ink/onboarding_ring_chosen",
    svg: r##"<svg xmlns="http://www.w3.org/2000/svg" width="96" height="96" viewBox="0 0 96 96"><path d="M48 6C73 4 91 22 90 48C91 74 71 91 47 90C21 91 5 72 6 47C5 22 23 7 48 6Z" fill="none" stroke="#000" stroke-width="2.9" stroke-linecap="round"/></svg>"##,
    width: 96.,
    height: 96.,
};

/// Dashed ink organic ring for a pending/uninstalled agent.
pub static RING_PENDING: Piece = Piece {
    name: "ink/onboarding_ring_pending",
    svg: r##"<svg xmlns="http://www.w3.org/2000/svg" width="96" height="96" viewBox="0 0 96 96"><path d="M48 6C73 4 91 22 90 48C91 74 71 91 47 90C21 91 5 72 6 47C5 22 23 7 48 6Z" fill="none" stroke="#000" stroke-width="2.2" stroke-dasharray="6 5" stroke-linecap="round"/></svg>"##,
    width: 96.,
    height: 96.,
};

/// Filled organic pocket under Step 3's folder chips.
pub static POCKET_FILL: Piece = Piece {
    name: "ink/onboarding_pocket_fill",
    svg: r##"<svg xmlns="http://www.w3.org/2000/svg" width="440" height="122" viewBox="0 0 440 122" preserveAspectRatio="none"><path d="M18 6C140 2 300 10 422 5C432 5 436 12 435 24C437 58 433 88 434 104C434 114 426 118 416 117C290 121 150 113 22 117C10 117 6 110 7 98C5 66 9 36 6 20C6 10 10 6 18 6Z" fill="#000"/></svg>"##,
    width: 440.,
    height: 122.,
};

/// Solid ink pocket border when a folder is picked.
pub static POCKET_PICKED: Piece = Piece {
    name: "ink/onboarding_pocket_picked",
    svg: r##"<svg xmlns="http://www.w3.org/2000/svg" width="440" height="122" viewBox="0 0 440 122" preserveAspectRatio="none"><path d="M18 6C140 2 300 10 422 5C432 5 436 12 435 24C437 58 433 88 434 104C434 114 426 118 416 117C290 121 150 113 22 117C10 117 6 110 7 98C5 66 9 36 6 20C6 10 10 6 18 6Z" fill="none" stroke="#000" stroke-width="2.2" stroke-linecap="round"/></svg>"##,
    width: 440.,
    height: 122.,
};

/// Dashed ink pocket border when no folder is picked yet.
pub static POCKET_EMPTY: Piece = Piece {
    name: "ink/onboarding_pocket_empty",
    svg: r##"<svg xmlns="http://www.w3.org/2000/svg" width="440" height="122" viewBox="0 0 440 122" preserveAspectRatio="none"><path d="M18 6C140 2 300 10 422 5C432 5 436 12 435 24C437 58 433 88 434 104C434 114 426 118 416 117C290 121 150 113 22 117C10 117 6 110 7 98C5 66 9 36 6 20C6 10 10 6 18 6Z" fill="none" stroke="#000" stroke-width="2" stroke-dasharray="7 6" stroke-linecap="round"/></svg>"##,
    width: 440.,
    height: 122.,
};

fn valid_box(width: f32, height: f32) -> bool {
    width > 0. && height > 0. && width.is_finite() && height.is_finite()
}

fn stretched(piece: &'static Piece, width: f32, height: f32) -> Placed {
    Placed {
        piece,
        x: 0.,
        y: 0.,
        width,
        height,
        flip_x: false,
        flip_y: false,
    }
}

/// Optional paper fill and ink stroke for an onboarding agent ring.
pub fn onboarding_ring(
    width: f32,
    height: f32,
    look: RingLook,
) -> Option<(Option<Placed>, Placed)> {
    if !valid_box(width, height) {
        return None;
    }
    let outline = match look {
        RingLook::Pending => &RING_PENDING,
        RingLook::Ready => &RING_READY,
        RingLook::Chosen => &RING_CHOSEN,
    };
    let fill = (look != RingLook::Pending).then(|| stretched(&RING_FILL, width, height));
    Some((fill, stretched(outline, width, height)))
}

/// Paper fill and ink stroke for Step 3's sketched folder pocket.
pub fn onboarding_pocket(width: f32, height: f32, picked: bool) -> Option<(Placed, Placed)> {
    if !valid_box(width, height) {
        return None;
    }
    let outline = match picked {
        true => &POCKET_PICKED,
        false => &POCKET_EMPTY,
    };
    Some((
        stretched(&POCKET_FILL, width, height),
        stretched(outline, width, height),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use resvg::usvg;

    #[test]
    fn onboarding_pieces_parse_as_valid_svg() {
        for piece in [
            &RING_FILL,
            &RING_READY,
            &RING_CHOSEN,
            &RING_PENDING,
            &POCKET_FILL,
            &POCKET_PICKED,
            &POCKET_EMPTY,
        ] {
            let tree = usvg::Tree::from_str(piece.svg, &usvg::Options::default());
            assert!(tree.is_ok(), "{}: {:?}", piece.name, tree.err());
        }
    }

    #[test]
    fn onboarding_layouts_handle_odd_sizes_and_states() {
        for bad in [0., -10., f32::NAN, f32::INFINITY] {
            assert!(onboarding_ring(bad, 96., RingLook::Ready).is_none());
            assert!(onboarding_pocket(440., bad, true).is_none());
        }
        let (fill, stroke) = onboarding_ring(96., 96., RingLook::Pending).unwrap();
        assert!(fill.is_none() && stroke.piece.name == RING_PENDING.name);
        let (fill, stroke) = onboarding_ring(96., 96., RingLook::Chosen).unwrap();
        assert!(fill.is_some() && stroke.piece.name == RING_CHOSEN.name);
        let (_, empty) = onboarding_pocket(520., 116., false).unwrap();
        let (_, picked) = onboarding_pocket(520., 116., true).unwrap();
        assert_eq!(empty.piece.name, POCKET_EMPTY.name);
        assert_eq!(picked.piece.name, POCKET_PICKED.name);
    }
}
