// Changed for Aere Agents: new here.
//! Aere's pen, on the screen: puts the pieces of `aere-ink` where a view wants a line. Each is a sprite that GPUI makes once and keeps.

use crate::theme::Palette;
use aere_ink::{Corners, Piece, Placed};
use gpui_kit::{
    AnyElement, App, AppContext as _, Bounds, Context, ElementId, Entity, Hsla, IntoElement,
    ParentElement as _, Pixels, Point, Render, RenderOnce, SharedString, Styled as _,
    TransformationMatrix, Window, canvas, checkerboard, div, point, px, quad, size,
};

/// How far a sheet's shadow falls.
const SHADE: f32 = 3.;
/// And how wide the one is that a whole sheet over the page has on its left.
pub(crate) const SHADOW: f32 = 5.;

pub(crate) fn place(
    at: Point<Pixels>,
    placed: &Placed,
    color: Hsla,
    window: &mut Window,
    cx: &App,
) {
    // In whole pixels of the screen: pieces that touch keep touching.
    let scale = window.scale_factor();
    let on = |v: Pixels| (f32::from(v) * scale).round();
    let ends = |start: Pixels, length: f32| (on(start), on(start + px(length)));
    let (left, right) = ends(at.x + px(placed.x), placed.width);
    let (top, bottom) = ends(at.y + px(placed.y), placed.height);
    let (width, height) = (
        (placed.piece.width * scale).round(),
        (placed.piece.height * scale).round(),
    );
    // The drawing is made at its own size and lies at the piece's upper left; from there it is stretched and turned over.
    let axis = |from: f32, to: f32, own: f32, flip: bool| {
        let by = (to - from) / own;
        if flip {
            (-by, to + by * from)
        } else {
            (by, from - by * from)
        }
    };
    let (x, y) = (
        axis(left, right, width, placed.flip_x),
        axis(top, bottom, height, placed.flip_y),
    );
    let there = TransformationMatrix {
        rotation_scale: [[x.0, 0.], [0., y.0]],
        translation: [x.1, y.1],
    };
    let bounds = Bounds::new(
        point(px(left / scale), px(top / scale)),
        size(px(width / scale), px(height / scale)),
    );
    let Piece { name, svg, .. } = placed.piece;
    if let Err(err) = window.paint_svg(
        bounds,
        SharedString::new_static(name),
        Some(svg.as_bytes()),
        there,
        color,
        cx,
    ) {
        tracing::warn!("{name}: {err:#}");
    }
}

/// Something drawn over the whole of the (`relative`) element it is in.
pub(crate) fn drawn(
    draw: impl FnOnce(Bounds<Pixels>, &mut Window, &mut App) + 'static,
) -> impl IntoElement + gpui_kit::Styled {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, cx| draw(bounds, window, cx),
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// The outline of the element it is in.
pub(crate) fn outline(corners: Corners, color: Hsla) -> AnyElement {
    drawn(move |bounds, window, cx| {
        let (width, height) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
        for placed in aere_ink::outline(width, height, corners) {
            place(bounds.origin, &placed, color, window, cx);
        }
    })
    .into_any_element()
}

/// The same shadow, along the left edge of a sheet that lies over the page.
pub(crate) fn edge_shadow(p: &Palette) -> gpui_kit::Div {
    div()
        .w(px(SHADOW))
        .h_full()
        .flex_none()
        .bg(checkerboard(p.foreground, 1.5))
}

/// A sheet of paper under what the element holds, with its outline and a hard, checkered shadow.
pub(crate) fn sheet(outlined: Hsla, p: &Palette) -> AnyElement {
    card(Corners::Card, SHADE, outlined, p)
}

/// The same, as round and with a shadow as far as it says.
pub(crate) fn card(corners: Corners, falls: f32, outlined: Hsla, p: &Palette) -> AnyElement {
    let (paper, shade) = (p.background, p.foreground);
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .child(drawn(move |bounds, window, _| {
            let radius = px(corners.radius());
            let mut under = bounds;
            under.origin += point(px(falls), px(falls));
            let checks = checkerboard(shade, 1.5);
            for (bounds, fill) in [(under, checks), (bounds, paper.into())] {
                window.paint_quad(quad(
                    bounds,
                    radius,
                    fill,
                    px(0.),
                    gpui_kit::transparent_black(),
                    Default::default(),
                ));
            }
        }))
        .child(outline(corners, outlined))
        .into_any_element()
}

/// The line between two parts of the window, on the left edge of the element it is in.
pub(crate) fn rule(p: &Palette) -> AnyElement {
    let color = p.foreground;
    drawn(move |bounds, window, cx| {
        for placed in aere_ink::rule(f32::from(bounds.size.height)) {
            place(bounds.origin, &placed, color, window, cx);
        }
    })
    .into_any_element()
}

/// One piece at its own size.
pub(crate) fn mark(piece: &'static Piece, color: Hsla) -> AnyElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, cx| {
            place(bounds.origin, &whole(piece, 0.), color, window, cx);
        },
    )
    .flex_none()
    .w(px(piece.width))
    .h(px(piece.height))
    .into_any_element()
}

/// Stop's ring, round the (`relative`) element it is in.
pub(crate) fn ring(p: &Palette) -> AnyElement {
    let color = p.red;
    drawn(move |bounds, window, cx| {
        let ring = Placed {
            width: f32::from(bounds.size.width),
            height: f32::from(bounds.size.height),
            ..whole(&aere_ink::STOP, 0.)
        };
        place(bounds.origin, &ring, color, window, cx);
    })
    .into_any_element()
}

/// The same, looking the other way.
pub(crate) fn turned(piece: &'static Piece, color: Hsla) -> AnyElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, cx| {
            let placed = Placed {
                flip_x: true,
                ..whole(piece, 0.)
            };
            place(bounds.origin, &placed, color, window, cx);
        },
    )
    .flex_none()
    .w(px(piece.width))
    .h(px(piece.height))
    .into_any_element()
}

fn whole(piece: &'static Piece, x: f32) -> Placed {
    Placed {
        piece,
        x,
        y: 0.,
        width: piece.width,
        height: piece.height,
        flip_x: false,
        flip_y: false,
    }
}

/// The red stroke under the words of the (`relative`) element it is in.
pub(crate) fn underline(p: &Palette) -> AnyElement {
    let color = p.red;
    drawn(move |bounds, window, cx| {
        let pen = &aere_ink::PEN;
        let stroke = Placed {
            x: -3.,
            y: f32::from(bounds.size.height) - 2.,
            width: f32::from(bounds.size.width) + 6.,
            ..whole(pen, 0.)
        };
        place(bounds.origin, &stroke, color, window, cx);
    })
    .into_any_element()
}

/// The pen goes through the words of the (`relative`) element it is in, so far from left to right.
pub(crate) fn strike(far: f32, p: &Palette) -> AnyElement {
    let color = p.red;
    drawn(move |bounds, window, cx| {
        if far <= 0. {
            return;
        }
        let pen = &aere_ink::PEN;
        let stroke = Placed {
            x: -2.,
            y: (f32::from(bounds.size.height) - pen.height) / 2. + 1.,
            width: (f32::from(bounds.size.width) + 4.) * far.min(1.),
            ..whole(pen, 0.)
        };
        place(bounds.origin, &stroke, color, window, cx);
    })
    .into_any_element()
}

/// A red wavy line as wide as there is room.
pub(crate) fn ripples(p: &Palette) -> gpui_kit::Div {
    let color = p.red.opacity(0.7);
    div()
        .relative()
        .flex_1()
        .min_w_0()
        .h(px(aere_ink::RIPPLE.height))
        .child(drawn(move |bounds, window, cx| {
            for placed in aere_ink::ripples(f32::from(bounds.size.width)) {
                place(bounds.origin, &placed, color, window, cx);
            }
        }))
}

/// Words in the hand of Aere's titles.
pub(crate) fn title(size: f32) -> gpui_kit::Div {
    div()
        .font_family(aere_ink::TITLE_FONT)
        .font_weight(gpui_kit::FontWeight::BOLD)
        .italic()
        .text_size(px(size))
        .line_height(px((size * 1.35).round()))
}

/// Somebody has to answer: a red stamp.
pub(crate) fn needs_you(p: &Palette) -> AnyElement {
    div()
        .flex_none()
        .rounded_full()
        .bg(p.red)
        .child(mark(&aere_ink::BANG, p.background))
        .into_any_element()
}

/// Wet ink running along: an agent is at work in the chat that is open. It stands still while it waits for the person.
#[track_caller]
pub(crate) fn wave(runs: bool, p: &Palette) -> AnyElement {
    let color = p.red;
    match runs {
        true => AnimatedWave {
            color,
            caller: *std::panic::Location::caller(),
        }
        .into_any_element(),
        false => draw_wave(0, color),
    }
}

fn draw_wave(step: u64, color: Hsla) -> AnyElement {
    const WIDTH: f32 = 50.;
    /// From one crest to the next.
    const CREST: f32 = 24.;
    const STEPS: u64 = 8;
    let along = (step % STEPS) as f32 / STEPS as f32;
    div()
        .relative()
        .flex_none()
        .w(px(WIDTH + 6.))
        .h(px(aere_ink::WAVE.height))
        .child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .h_full()
                .w(px(WIDTH))
                .overflow_hidden()
                .child(drawn(move |bounds, window, cx| {
                    let wave = whole(&aere_ink::WAVE, -CREST * along);
                    place(bounds.origin, &wave, color, window, cx);
                })),
        )
        // The drop at its end rides the wave.
        .child({
            let height = aere_ink::WAVE.height / 2.
                - 4.2 * ((WIDTH / CREST + along) * std::f32::consts::TAU).sin();
            div()
                .absolute()
                .left(px(WIDTH - 2.5))
                .top(px(height - 2.8))
                .size(px(5.6))
                .rounded_full()
                .bg(color)
        })
        .into_any_element()
}

struct WaveView {
    color: Hsla,
}

impl Render for WaveView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let color = self.color;
        crate::spinner::stepping(move |step| draw_wave(step, color))
    }
}

#[derive(IntoElement)]
struct AnimatedWave {
    color: Hsla,
    caller: std::panic::Location<'static>,
}

impl RenderOnce for AnimatedWave {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let color = self.color;
        // Isolate the animated wave into its own view entity without registering a parent
        // observer, so `spinner::Clock` notifies only this tiny view instead of `WorkspaceView`.
        window.with_global_id(ElementId::CodeLocation(self.caller), |id, window| {
            window.with_element_state(id, |state: Option<Entity<WaveView>>, _| {
                let entity = match state {
                    Some(entity) => {
                        if entity.read(cx).color != color {
                            entity.update(cx, |view, cx| {
                                view.color = color;
                                cx.notify();
                            });
                        }
                        entity
                    }
                    None => cx.new(|_| WaveView { color }),
                };
                (entity.clone(), entity)
            })
        })
    }
}
