// Changed for Aere Agents.
//! The drawn title bars on Windows.
//!
//! Windows open with a transparent title bar so that, on macOS, the traffic
//! lights sit over our own top strips. On Windows that removes the system's
//! title bar altogether: nothing is left to move the window by, and no
//! minimize, maximize or close buttons. So there the strips say which parts
//! are the title bar ([`MovesWindow`]) and draw the three buttons
//! ([`controls`]). Both work through Windows' own hit test (`WM_NCHITTEST`),
//! so dragging, double-clicking, Snap and the Snap layouts flyout behave as
//! they do in any Windows app.
//!
//! On a Mac the strips move the window themselves ([`OWNS_DRAG`]): what the
//! system takes for its title bar is of another height than ours, and has the
//! window's buttons and others in it that a press belongs to.

use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::base::TextSelection;
use gpui_kit::component::{Icon, Sizable as _, h_flex};
use gpui_kit::{
    AnyElement, App, DispatchPhase, InteractiveElement, IntoElement as _, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Point, Styled as _,
    Window, WindowControlArea, div, px,
};
use std::cell::Cell;

/// This platform needs the window's buttons drawn by us.
pub(crate) const DRAWS_CONTROLS: bool = cfg!(target_os = "windows");

/// This platform's windows are moved by the strips, not by the system.
pub(crate) const OWNS_DRAG: bool = cfg!(target_os = "macos");

/// So far the pointer goes before a press on a strip moves the window.
const MOVES_AFTER: f32 = 2.;
/// A press on a name is a click more often: the hand may shake a little.
const NAME_MOVES_AFTER: f32 = 5.;

thread_local! {
    /// Where a strip was pressed that hasn't moved the window yet, while the
    /// button is held.
    static HELD: Cell<Option<Point<Pixels>>> = const { Cell::new(None) };
    /// The last press on a strip was the strip's own.
    static IS_ITS_OWN: Cell<bool> = const { Cell::new(false) };
    /// The button was pressed on a name (`holds_window`).
    static IS_A_NAME: Cell<bool> = const { Cell::new(false) };
}

/// Whether the press on a strip that just became a click was one of a control
/// in it.
pub(crate) fn was_claimed(cx: &App) -> bool {
    match OWNS_DRAG {
        true => !IS_ITS_OWN.get(),
        false => crate::press::claimed(cx),
    }
}

/// Width of each window button, as Windows draws its own.
const BUTTON_WIDTH: f32 = 46.;

/// What the three of them take, where we draw them.
pub(crate) const CONTROLS_WIDTH: f32 = if DRAWS_CONTROLS {
    3. * BUTTON_WIDTH
} else {
    0.
};

pub(crate) trait MovesWindow: InteractiveElement + Sized {
    /// Pressing this strip moves the window, as a title bar does.
    ///
    /// Controls in the strip keep their presses: they claim them
    /// ([`crate::press`]), and the strip then tells Windows the press was
    /// taken, so it doesn't start moving the window instead.
    fn moves_window(self) -> Self {
        if OWNS_DRAG {
            return moves_on_drag(self);
        }
        if !DRAWS_CONTROLS {
            return self;
        }
        self.window_control_area(WindowControlArea::Drag)
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                if crate::press::claimed(cx) {
                    cx.stop_propagation();
                } else {
                    // Windows moves the window and keeps the mouse-up: a
                    // text selection started here would never end.
                    gpui_kit::component::GlobalState::suppress_text_selection(cx);
                }
            })
    }
}

impl<T: InteractiveElement> MovesWindow for T {}

fn moves_on_drag<T: InteractiveElement>(strip: T) -> T {
    strip.on_mouse_down(MouseButton::Left, |press, window, cx| {
        let is_its_own = !crate::press::claimed(cx);
        IS_ITS_OWN.set(is_its_own);
        // The second press on a name in the strip selects a word of it.
        let selects =
            press.click_count > 1 && TextSelection::is_selectable_at(press.position, window, cx);
        if is_its_own && !selects {
            HELD.set(Some(press.position));
            // The system keeps the mouse-up of a window that was moved: a
            // text selection started here would never end.
            gpui_kit::component::GlobalState::suppress_text_selection(cx);
        }
    })
}

/// So high is what a dialog leaves alone at the top of a window, for moving it.
const ABOVE_DIALOGS: f32 = 34.;

/// Goes into each window with strips, before all else: moves it with the
/// pointer, which may have left the strip with the first event.
pub(crate) fn mover() -> impl gpui_kit::IntoElement {
    gpui_kit::canvas(
        |_, _, _| (),
        |_, (), window, _| {
            if OWNS_DRAG || cfg!(test) {
                listens(window);
            }
        },
    )
    .absolute()
    .size_0()
}

fn listens(window: &mut Window) {
    window.on_mouse_event(|press: &MouseDownEvent, phase, window, cx| {
        if phase == DispatchPhase::Capture {
            HELD.set(None);
            IS_A_NAME.set(false);
            return;
        }
        // The strips are under the dialog. (This comes after all that is in it.)
        if OWNS_DRAG
            && press.button == MouseButton::Left
            && press.position.y < px(ABOVE_DIALOGS)
            && !crate::press::claimed(cx)
            && gpui_kit::component::WindowExt::has_active_dialog(window, cx)
        {
            HELD.set(Some(press.position));
            gpui_kit::component::GlobalState::suppress_text_selection(cx);
        }
    });
    window.on_mouse_event(|_: &MouseUpEvent, phase, _, _| {
        if phase == DispatchPhase::Capture {
            HELD.set(None);
        }
    });
    window.on_mouse_event(|moved: &MouseMoveEvent, phase, window, _| {
        let held = HELD.get();
        let Some(from) = held.filter(|_| phase == DispatchPhase::Capture && moved.dragging())
        else {
            return;
        };
        let way = moved.position - from;
        let after = match IS_A_NAME.get() {
            true => NAME_MOVES_AFTER,
            false => MOVES_AFTER,
        };
        if way.x.abs().max(way.y.abs()) >= px(after) {
            HELD.set(None);
            if !window.is_fullscreen() {
                #[cfg(not(test))]
                window.start_window_move();
                #[cfg(test)]
                tests::MOVED.set(tests::MOVED.get() + 1);
            }
        }
    });
}

/// For a name in a strip that does something when it is pressed: people take
/// the window there too.
pub(crate) trait HoldsWindow: InteractiveElement + Sized {
    fn holds_window(self) -> Self {
        match OWNS_DRAG {
            true => self.on_mouse_down(MouseButton::Left, |press, _, _| {
                HELD.set(Some(press.position));
                IS_A_NAME.set(true);
            }),
            false => self,
        }
    }
}

impl<T: InteractiveElement> HoldsWindow for T {}

/// Minimize, maximize (or restore) and close, for the right end of the top
/// strip, as tall as the strip. `None` where the system draws its own.
pub(crate) fn controls(window: &Window, p: &Palette) -> Option<AnyElement> {
    if !DRAWS_CONTROLS {
        return None;
    }
    let maximize = if window.is_maximized() {
        IconName::WindowRestore
    } else {
        IconName::WindowMaximize
    };
    Some(
        h_flex()
            .h_full()
            .flex_shrink_0()
            .child(button(
                "window-minimize",
                IconName::WindowMinimize,
                WindowControlArea::Min,
                p,
            ))
            .child(button(
                "window-maximize",
                maximize,
                WindowControlArea::Max,
                p,
            ))
            .child(button(
                "window-close",
                IconName::WindowClose,
                WindowControlArea::Close,
                p,
            ))
            .into_any_element(),
    )
}

/// One button. Windows does what it is for (the press goes to the area, not
/// to us), so it has no click handler of its own. It occludes the strip
/// under it, or the strip's drag area would be what Windows finds there.
fn button(
    id: &'static str,
    icon: IconName,
    area: WindowControlArea,
    p: &Palette,
) -> impl gpui_kit::IntoElement {
    let close = matches!(area, WindowControlArea::Close);
    let (hover_bg, hover_fg) = if close {
        // Windows' own close red, with a white cross.
        (gpui_kit::rgb(0xc42b1c).into(), gpui_kit::white())
    } else {
        (p.hover, p.foreground)
    };
    div()
        .id(id)
        .w(px(BUTTON_WIDTH))
        .h_full()
        .flex()
        .items_center()
        .justify_center()
        .text_color(p.muted_foreground)
        .occlude()
        .window_control_area(area)
        .hover(move |d| d.bg(hover_bg).text_color(hover_fg))
        .child(Icon::new(icon).small())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::press::ClaimsPress as _;
    use gpui_kit::{Context, IntoElement, Modifiers, Render, StatefulInteractiveElement as _};
    use gpui_kit::{TestAppContext, point};

    thread_local! {
        /// (A test's window can't be moved.)
        pub(super) static MOVED: Cell<usize> = const { Cell::new(0) };
        static DOUBLE: Cell<usize> = const { Cell::new(0) };
    }

    struct Strip;

    impl Render for Strip {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let button = div().id("button").size(px(40.)).claims_press();
            let strip = moves_on_drag(div().id("strip").w_full().h(px(40.)));
            let strip = strip.on_click(|event, _, _| {
                if event.click_count() == 2 && IS_ITS_OWN.get() {
                    DOUBLE.set(DOUBLE.get() + 1);
                }
            });
            div()
                .size_full()
                .child(mover())
                .child(strip.child(button.on_click(|_, _, _| {})))
        }
    }

    #[gpui::test]
    fn a_strip_moves_the_window_but_nothing_in_it_does(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (_, cx) = cx.add_window_view(|_, _| Strip);
        let left = MouseButton::Left;
        // (As the window's text selection does with each one.)
        let new_press = |_: &mut Window, cx: &mut App| {
            gpui_kit::component::GlobalState::reset_text_selection_suppression(cx)
        };
        let mut drags = |from: (f32, f32), to: (f32, f32)| {
            let before = MOVED.get();
            let at = |(x, y): (f32, f32)| point(px(x), px(y));
            cx.update(new_press);
            cx.simulate_mouse_down(at(from), left, Modifiers::default());
            cx.simulate_mouse_move(at(to), left, Modifiers::default());
            cx.simulate_mouse_up(at(to), left, Modifiers::default());
            MOVED.get() - before
        };
        assert_eq!(drags((100., 20.), (110., 20.)), 1);
        assert_eq!(drags((100., 20.), (101., 20.)), 0, "a hand that shakes");
        assert_eq!(drags((20., 20.), (60., 20.)), 0, "pressed on the button");
        assert_eq!(drags((100., 200.), (100., 20.)), 0, "from below it");
        assert_eq!(drags((100., 30.), (100., 90.)), 1, "out of it at once");
        // Pressed on it and let go beside it, before it had moved.
        assert_eq!(drags((100., 39.), (100., 40.)), 0);
        assert_eq!(drags((100., 200.), (100., 20.)), 0);
        let mut presses = |x: f32| {
            let before = DOUBLE.get();
            for click_count in [1, 2] {
                cx.update(new_press);
                let position = point(px(x), px(20.));
                let modifiers = Modifiers::default();
                cx.simulate_event(gpui_kit::MouseDownEvent {
                    button: left,
                    position,
                    modifiers,
                    click_count,
                    first_mouse: false,
                });
                cx.simulate_event(gpui_kit::MouseUpEvent {
                    button: left,
                    position,
                    modifiers,
                    click_count,
                });
            }
            DOUBLE.get() - before
        };
        assert_eq!(presses(100.), 1);
        assert_eq!(presses(20.), 0);
    }
}
