// Changed for Aere Agents: new here.
//! The parts of a conversation that are drawn the same wherever it lives, here or on another machine: its timeline and the
//! message box under it.

use super::*;
use crate::items::render_row;
use gpui_kit::StyleRefinement;
use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::component::message_scroller::MessageScroller;
use gpui_kit::rems;

/// A conversation's rows in the same scrolling frame everywhere: same margins, same fade under the last line, and the same room
/// for Cue below it.
// Seven explicit layout inputs; a props struct would be noise at the only two call sites.
#[allow(clippy::too_many_arguments)]
pub(super) fn timeline(
    id: impl Into<SharedString>,
    thread: &Entity<ThreadState>,
    store: &Entity<AppStore>,
    palette: &Palette,
    paper: gpui_kit::Hsla,
    following: bool,
    roomy: bool,
    inset: f32,
    cx: &App,
) -> AnyElement {
    let scroller = thread.read(cx).scroller.clone();
    let (thread, store, palette) = (thread.clone(), store.clone(), palette.clone());
    let rows = MessageScroller::new(id, scroller, move |ix, window, cx| {
        render_row(&thread, &store, &palette, ix, window, cx)
    })
    .scrollbar(!following)
    .with_bottom_fade(paper)
    .with_row_style(
        StyleRefinement::default()
            .pb(px(0.))
            .pl(px(0.))
            .pr(px(inset)),
    )
    .with_list_style(StyleRefinement::default().pb(px(if roomy { crate::cue::ROOM } else { 8. })))
    .with_jump_button_style(StyleRefinement::default().mr(px(inset)))
    .flex_1();
    crate::chat_zoom::drawn(rows, cx).into_any_element()
}

/// A conversation with the terminal dock under it: it slides in, and the person resizes it by its top edge. `measured` keeps
/// how high it was last laid out.
pub(super) fn terminal_dock(
    id: &'static str,
    body: AnyElement,
    dock: AnyElement,
    amount: f32,
    height: f32,
    measured: std::rc::Rc<std::cell::Cell<f32>>,
    p: &Palette,
) -> AnyElement {
    use gpui_kit::component::resizable::{resizable_panel, v_resizable};
    const LEAST: f32 = 120.;
    if amount <= 0. {
        return body;
    }
    if amount < 1. {
        // Mid-slide: the dock at its full height, partly shown (so the shell isn't resized every frame).
        return v_flex()
            .size_full()
            .child(div().flex_1().min_h_0().w_full().child(body))
            .child(
                div()
                    .flex_none()
                    .w_full()
                    .h(px(height * amount))
                    .overflow_hidden()
                    .border_t_1()
                    .border_color(p.border)
                    .child(div().w_full().h(px(height)).child(dock)),
            )
            .into_any_element();
    }
    div()
        .size_full()
        .child(
            v_resizable(id).child(resizable_panel().child(body)).child(
                resizable_panel()
                    .size(px(height))
                    .size_range(px(LEAST)..px(2000.))
                    .child(
                        div()
                            .size_full()
                            .relative()
                            .border_t_1()
                            .border_color(p.border)
                            .child(dock)
                            .child(
                                gpui_kit::canvas(
                                    move |bounds, _, _| measured.set(f32::from(bounds.size.height)),
                                    |_, _, _, _| {},
                                )
                                .absolute()
                                .size_full(),
                            ),
                    ),
            ),
        )
        .into_any_element()
}

/// The message box's frame, with the room its contents keep around them.
pub(super) fn composer_card() -> gpui_kit::Stateful<gpui_kit::Div> {
    v_flex().id("composer-card").relative().p(px(10.)).gap_2()
}

/// The words written in the message box, at the size the person has the chats.
pub(super) fn textarea(
    field: &Entity<TextareaState>,
    aria_label: SharedString,
    zoom: f32,
    readonly: bool,
    disabled: bool,
) -> AnyElement {
    Textarea::new(field)
        .aria_label(aria_label)
        .readonly(readonly)
        .appearance(false)
        .disabled(disabled)
        .text_size(rems(zoom))
        .line_height(rems(1.25 * zoom))
        .into_any_element()
}
