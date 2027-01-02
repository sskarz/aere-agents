// Changed for Aere Agents: new here.
//! Pure-ink drawings and motion helpers for the Direction C onboarding canvas:
//! dotted paper, hand-drawn organic agent rings, sketched folder pocket, and
//! Reduce-Motion-aware entrance transitions. No red lines anywhere.

use crate::ink;
use crate::theme::Palette;
use aere_ink::{Piece, Placed};
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, IntoElement as _, ParentElement as _, SharedString,
    Styled as _, div, ease_out_quint, px, relative,
};
use web_time::Duration;

/// Visual state of a spatial hand-drawn ink ring around an agent logo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RingLook {
    Pending,
    Ready,
    Chosen,
}

static RING_FILL: Piece = Piece {
    name: "onboarding/ring_fill",
    svg: r##"<svg xmlns="http://www.w3.org/2000/svg" width="96" height="96" viewBox="0 0 96 96"><path d="M48 6C73 4 91 22 90 48C91 74 71 91 47 90C21 91 5 72 6 47C5 22 23 7 48 6Z" fill="#000"/></svg>"##,
    width: 96.,
    height: 96.,
};

static RING_READY: Piece = Piece {
    name: "onboarding/ring_ready",
    svg: r##"<svg xmlns="http://www.w3.org/2000/svg" width="96" height="96" viewBox="0 0 96 96"><path d="M48 6C73 4 91 22 90 48C91 74 71 91 47 90C21 91 5 72 6 47C5 22 23 7 48 6Z" fill="none" stroke="#000" stroke-width="2.2" stroke-linecap="round"/></svg>"##,
    width: 96.,
    height: 96.,
};

static RING_CHOSEN: Piece = Piece {
    name: "onboarding/ring_chosen",
    svg: r##"<svg xmlns="http://www.w3.org/2000/svg" width="96" height="96" viewBox="0 0 96 96"><path d="M48 6C73 4 91 22 90 48C91 74 71 91 47 90C21 91 5 72 6 47C5 22 23 7 48 6Z" fill="none" stroke="#000" stroke-width="2.9" stroke-linecap="round"/></svg>"##,
    width: 96.,
    height: 96.,
};

static RING_PENDING: Piece = Piece {
    name: "onboarding/ring_pending",
    svg: r##"<svg xmlns="http://www.w3.org/2000/svg" width="96" height="96" viewBox="0 0 96 96"><path d="M48 6C73 4 91 22 90 48C91 74 71 91 47 90C21 91 5 72 6 47C5 22 23 7 48 6Z" fill="none" stroke="#000" stroke-width="2.2" stroke-dasharray="6 5" stroke-linecap="round"/></svg>"##,
    width: 96.,
    height: 96.,
};

static POCKET_FILL: Piece = Piece {
    name: "onboarding/pocket_fill",
    svg: r##"<svg xmlns="http://www.w3.org/2000/svg" width="440" height="122" viewBox="0 0 440 122" preserveAspectRatio="none"><path d="M18 6C140 2 300 10 422 5C432 5 436 12 435 24C437 58 433 88 434 104C434 114 426 118 416 117C290 121 150 113 22 117C10 117 6 110 7 98C5 66 9 36 6 20C6 10 10 6 18 6Z" fill="#000"/></svg>"##,
    width: 440.,
    height: 122.,
};

static POCKET_PICKED: Piece = Piece {
    name: "onboarding/pocket_picked",
    svg: r##"<svg xmlns="http://www.w3.org/2000/svg" width="440" height="122" viewBox="0 0 440 122" preserveAspectRatio="none"><path d="M18 6C140 2 300 10 422 5C432 5 436 12 435 24C437 58 433 88 434 104C434 114 426 118 416 117C290 121 150 113 22 117C10 117 6 110 7 98C5 66 9 36 6 20C6 10 10 6 18 6Z" fill="none" stroke="#000" stroke-width="2.2" stroke-linecap="round"/></svg>"##,
    width: 440.,
    height: 122.,
};

static POCKET_EMPTY: Piece = Piece {
    name: "onboarding/pocket_empty",
    svg: r##"<svg xmlns="http://www.w3.org/2000/svg" width="440" height="122" viewBox="0 0 440 122" preserveAspectRatio="none"><path d="M18 6C140 2 300 10 422 5C432 5 436 12 435 24C437 58 433 88 434 104C434 114 426 118 416 117C290 121 150 113 22 117C10 117 6 110 7 98C5 66 9 36 6 20C6 10 10 6 18 6Z" fill="none" stroke="#000" stroke-width="2" stroke-dasharray="7 6" stroke-linecap="round"/></svg>"##,
    width: 440.,
    height: 122.,
};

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

/// Dotted paper backdrop matching Aere's notebook surface in light and dark.
pub(super) fn dotted_paper(p: &Palette) -> AnyElement {
    let dot = p.border.opacity(if p.dark { 0.72 } else { 0.9 });
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .overflow_hidden()
        .child(ink::drawn(move |bounds, window, cx| {
            let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
            for placed in aere_ink::dots(w, h) {
                ink::place(bounds.origin, &placed, dot, window, cx);
            }
        }))
        .into_any_element()
}

/// Hand-drawn organic ink ring (96x96) for an agent node. Ink stroke only.
pub(super) fn ink_ring(look: RingLook, p: &Palette) -> AnyElement {
    let (paper, stroke) = (p.background, p.foreground);
    let outline = match look {
        RingLook::Pending => &RING_PENDING,
        RingLook::Ready => &RING_READY,
        RingLook::Chosen => &RING_CHOSEN,
    };
    let filled = look != RingLook::Pending;
    ink::drawn(move |bounds, window, cx| {
        let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
        if filled {
            ink::place(
                bounds.origin,
                &stretched(&RING_FILL, w, h),
                paper,
                window,
                cx,
            );
        }
        ink::place(bounds.origin, &stretched(outline, w, h), stroke, window, cx);
    })
    .into_any_element()
}

/// Hand-drawn ink folder pocket for Step 3: dashed when empty, solid ink when picked.
pub(super) fn ink_pocket(picked: bool, p: &Palette) -> AnyElement {
    let (paper, stroke) = (p.background, p.foreground);
    let outline = match picked {
        true => &POCKET_PICKED,
        false => &POCKET_EMPTY,
    };
    ink::drawn(move |bounds, window, cx| {
        let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
        ink::place(
            bounds.origin,
            &stretched(&POCKET_FILL, w, h),
            paper,
            window,
            cx,
        );
        ink::place(bounds.origin, &stretched(outline, w, h), stroke, window, cx);
    })
    .into_any_element()
}

/// Compact pure-ink progress pill for 1-click agent installation inside a spatial node.
pub(super) fn progress_bar(share: f32, p: &Palette) -> AnyElement {
    let fill = div()
        .h_full()
        .rounded_full()
        .bg(p.foreground)
        .w(relative(share.clamp(0.08, 1.0)));
    div()
        .w(px(62.))
        .h(px(4.))
        .rounded_full()
        .bg(p.border)
        .overflow_hidden()
        .child(fill)
        .into_any_element()
}

/// Smooth rise + fade entrance; instant and timer-free under Reduce Motion.
pub(super) fn enter(
    id: SharedString,
    delay_ms: u64,
    rise: f32,
    reduced: bool,
    content: AnyElement,
) -> AnyElement {
    if reduced {
        return content;
    }
    let total_ms = 300 + delay_ms;
    let lead = (delay_ms as f32) / (total_ms as f32);
    let anim = Animation::new(Duration::from_millis(total_ms)).with_easing(ease_out_quint());
    div()
        .relative()
        .child(content)
        .with_animation(id, anim, move |d, along| {
            let p = if lead <= 0. {
                along
            } else {
                ((along - lead) / (1. - lead)).clamp(0., 1.)
            };
            d.opacity(p).top(px(rise * (1. - p)))
        })
        .into_any_element()
}
