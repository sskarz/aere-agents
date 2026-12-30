//! Close, minimize and zoom on a Mac, drawn by hand as today's Aere draws them. The system's own stay where nobody sees them (a menu's Close or
//! Minimize goes through them), and come back in full screen, in the bar that slides down.

use crate::ink;
use crate::press::ClaimsPress as _;
use crate::reader::Says as _;
use crate::theme::Palette;
use aere_ink::Piece;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, InteractiveElement as _, IntoElement as _, ParentElement as _, Pixels, Point,
    StatefulInteractiveElement as _, Styled as _, Window, div, point, px,
};

/// This platform has them drawn by us.
pub(crate) const DRAWN: bool = cfg!(target_os = "macos");

/// One of them, and what is between two.
const SIZE: f32 = 14.;
const GAP: f32 = 8.;
/// What the three of them take.
const WIDTH: f32 = 3. * SIZE + 2. * GAP;

/// Painted after every dialog and menu.
pub(crate) const OVER: usize = 1_000;

const GROUP: &str = "window-buttons";

/// Where the system's own are in a window that draws them: out of sight, as high as before, which is what the system goes by for its title bar.
pub(crate) fn system_ones() -> Point<Pixels> {
    point(px(if DRAWN { -200. } else { 16. }), px(18.))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Does {
    Close,
    Minimize,
    Zoom,
    FullScreen,
    Nothing,
}

/// What a press on one of them does.
fn does(button: Does, option: bool, is_full_screen: bool) -> Does {
    match (button, is_full_screen) {
        (Does::Zoom, true) => Does::FullScreen,
        (Does::Zoom, false) if option => Does::FullScreen,
        // As the system has it: a window in full screen can't go into the Dock.
        (Does::Minimize, true) => Does::Nothing,
        _ => button,
    }
}

/// The three of them.
pub(crate) fn buttons(p: &Palette, window: &Window) -> AnyElement {
    let button = |id: &'static str, what: Does, says: &'static str, sign: &'static Piece| {
        let on_hover = match what {
            Does::Close => p.red,
            _ => p.foreground,
        };
        // As the system has it: in full screen the middle one is out of use.
        let is_off = does(what, false, window.is_fullscreen()) == Does::Nothing;
        let faint = match window.is_window_active() && !is_off {
            true => p.foreground,
            false => p.foreground.opacity(0.26),
        };
        let circle = |paper, line| {
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .child(div().absolute().inset(px(1.2)).rounded_full().bg(paper))
                .child(over(&aere_ink::BUTTON, line))
        };
        div()
            .id(id)
            .debug_selector(|| id.into())
            .says_quietly(says)
            .relative()
            .flex_none()
            .size(px(SIZE))
            .child(
                circle(p.background, faint)
                    .when(!is_off, |d| d.group_hover(GROUP, |d| d.invisible())),
            )
            .when(!is_off, |d| {
                d.child(
                    circle(on_hover, p.foreground)
                        .child(over(sign, p.page))
                        .invisible()
                        .group_hover(GROUP, |d| d.visible()),
                )
                .tooltip(move |window, cx| Tooltip::new(says).build(window, cx))
            })
            .claims_press()
            .on_click(move |event, window, cx| {
                cx.stop_propagation();
                let option = event.modifiers().alt;
                match does(what, option, window.is_fullscreen()) {
                    Does::Close => crate::windows::close(window, cx),
                    Does::Minimize => window.minimize_window(),
                    Does::Zoom => window.zoom_window(),
                    Does::FullScreen => window.toggle_fullscreen(),
                    Does::Nothing => {}
                }
            })
    };
    div()
        .group(GROUP)
        // (A press on them isn't one beside the dialog.)
        .occlude()
        .flex()
        .flex_none()
        .w(px(WIDTH))
        .gap(px(GAP))
        .child(button(
            "window-close",
            Does::Close,
            "Close",
            &aere_ink::CLOSE,
        ))
        .child(button(
            "window-minimize",
            Does::Minimize,
            "Minimize",
            &aere_ink::MINIMIZE,
        ))
        .child(button("window-zoom", Does::Zoom, "Zoom", &aere_ink::ZOOM))
        .into_any_element()
}

fn over(piece: &'static Piece, color: gpui_kit::Hsla) -> gpui_kit::Div {
    div()
        .absolute()
        .top_0()
        .left_0()
        .child(ink::mark(piece, color))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn option_and_full_screen_change_what_they_do() {
        let of = |button| {
            [(false, false), (true, false), (false, true)]
                .map(|(option, full)| does(button, option, full))
        };
        assert_eq!(of(Does::Close), [Does::Close; 3]);
        assert_eq!(
            of(Does::Minimize),
            [Does::Minimize, Does::Minimize, Does::Nothing]
        );
        assert_eq!(
            of(Does::Zoom),
            [Does::Zoom, Does::FullScreen, Does::FullScreen]
        );
    }
}
