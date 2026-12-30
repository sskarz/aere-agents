// Changed for Aere Agents: new here.
//! A reader's press gets to what it is meant for, or to nothing.
//!
//! GPUI presses for a reader with a pointer that isn't there, at the middle of what is to be pressed, wherever that is: scrolled away or
//! under something else, the press would be another control's, a card's "Allow" among them. So what is drawn by hand looks first whether it
//! is under that pointer ([`reaches`]), and is scrolled into sight if it isn't. gpui-kit's buttons can't be told to: there a card that asks
//! takes such a press only in the middle of one of its own answers ([`answers`], [`is_astray`]).

use gpui_kit::accesskit::Action;
use gpui_kit::{
    AnyElement, App, Bounds, DispatchPhase, Div, InteractiveElement as _, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, PlatformInput, Point,
    ScrollDelta, ScrollEvent, ScrollHandle, SharedString, Stateful,
    StatefulInteractiveElement as _, Styled as _, Window, WindowId, canvas, div, point, px, size,
};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

/// Something that can be pressed, where it stands, and whether the pointer was on it when it moved last.
#[derive(Clone, Default)]
struct Place {
    at: ScrollHandle,
    is_under: Rc<Cell<bool>>,
}

#[derive(Default)]
struct Presses {
    /// What a reader wants to press once it is in sight, and those that are called so in the picture after.
    wanted: Option<(SharedString, Vec<Place>)>,
    /// Where the pointer moved last. A reader's press comes without a move.
    pointers: HashMap<WindowId, Point<Pixels>>,
    /// Where the cards that ask take a reader's press.
    answers: HashMap<WindowId, Vec<Bounds<Pixels>>>,
}

thread_local! {
    static PRESSES: RefCell<Presses> = Default::default();
}

/// A window begins to draw itself.
pub(super) fn next_frame(window: &Window) {
    let id = window.window_handle().window_id();
    PRESSES.with_borrow_mut(|it| match super::is_on(window) {
        true => it.answers.entry(id).or_default().clear(),
        false => {
            it.answers.remove(&id);
        }
    });
}

/// Goes to the root of a window: it sees the pointer go.
pub(super) fn sees_the_pointer() -> impl IntoElement {
    let paints = |_, (), window: &mut Window, _: &mut App| {
        window.on_mouse_event(|e: &MouseMoveEvent, phase, window, _| {
            if phase == DispatchPhase::Capture {
                let id = window.window_handle().window_id();
                PRESSES.with_borrow_mut(|it| it.pointers.insert(id, e.position));
            }
        });
    };
    canvas(|_, _, _| (), paints).absolute().size_0()
}

pub(super) fn reaches(control: Stateful<Div>, name: &SharedString) -> Stateful<Div> {
    if !super::ON.get() {
        return control;
    }
    let place = Place::default();
    PRESSES.with_borrow_mut(|it| {
        if let Some((wanted, places)) = &mut it.wanted
            && wanted == name
        {
            places.push(place.clone());
        }
    });
    let (is_under, name) = (place.is_under.clone(), name.clone());
    control
        .track_scroll(&place.at)
        .on_mouse_move(move |_, _, _| is_under.set(true))
        .on_a11y_action(Action::Click, move |_, window, cx| {
            if !presses(&place, window, cx) {
                comes_into_sight(place.at.bounds(), window, cx);
                PRESSES.with_borrow_mut(|it| it.wanted = Some((name.clone(), vec![])));
                window.refresh();
                // (The first is called before that picture, the second after it.)
                window.on_next_frame(|window, _| {
                    window.on_next_frame(presses_what_came);
                    window.refresh();
                });
            }
        })
}

/// Whether it was there to be pressed.
fn presses(place: &Place, window: &mut Window, cx: &mut App) -> bool {
    let (position, before) = (place.at.bounds().center(), window.mouse_position());
    place.is_under.set(false);
    moves(position, window, cx);
    let is_there = place.is_under.get();
    if is_there {
        let (button, modifiers) = (MouseButton::Left, Default::default());
        let down = MouseDownEvent {
            button,
            position,
            modifiers,
            click_count: 1,
            first_mouse: false,
        };
        let up = MouseUpEvent {
            button,
            position,
            modifiers,
            click_count: 1,
        };
        window.dispatch_event(PlatformInput::MouseDown(down), cx);
        window.dispatch_event(PlatformInput::MouseUp(up), cx);
    }
    moves(before, window, cx);
    is_there
}

fn moves(position: Point<Pixels>, window: &mut Window, cx: &mut App) {
    let moved = MouseMoveEvent {
        position,
        pressed_button: None,
        modifiers: Default::default(),
    };
    window.dispatch_event(PlatformInput::MouseMove(moved), cx);
}

fn presses_what_came(window: &mut Window, cx: &mut App) {
    let wanted = PRESSES.with_borrow_mut(|it| it.wanted.take());
    // Two that are called the same: now that they are in sight, the person says which.
    if let Some((_, places)) = wanted
        && let [place] = &places[..]
    {
        presses(place, window, cx);
    }
}

/// As if the person turned the wheel until it is in the middle of the window.
fn comes_into_sight(at: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
    let (middle, before) = (window.viewport_size().height / 2., window.mouse_position());
    let turned = ScrollEvent {
        position: point(at.center().x, middle),
        delta: ScrollDelta::Pixels(point(px(0.), middle - at.center().y)),
        ..Default::default()
    };
    window.dispatch_event(PlatformInput::Scroll(turned), cx);
    moves(before, window, cx);
}

/// A row with something in it that Tab goes to: it comes into sight then.
pub(crate) fn follows_tab(row: Stateful<Div>) -> Stateful<Div> {
    let at = ScrollHandle::new();
    row.track_scroll(&at).on_key_up(move |e, window, cx| {
        let at = at.bounds();
        let is_seen = at.top() >= px(0.) && at.bottom() <= window.viewport_size().height;
        if e.keystroke.key == "tab" && !is_seen {
            window.defer(cx, move |window, cx| comes_into_sight(at, window, cx));
        }
    })
}

/// An answer on a card that asks: a reader's press gets to it. On such a card all that can be pressed goes through this or [`field`], or a
/// reader can't press it.
pub(crate) fn answers(button: impl IntoElement) -> AnyElement {
    if !super::ON.get() {
        return button.into_any_element();
    }
    let place = place(|at| Bounds::centered_at(at.center(), size(px(2.), px(2.))));
    (div().relative().flex_none().max_w_full())
        .child(button)
        .child(place)
        .into_any_element()
}

/// Goes over a field on a card that asks, into something `relative`: a press on it only brings the keyboard there.
pub(crate) fn field() -> Option<impl IntoElement> {
    super::ON.get().then(|| place(|at| at))
}

fn place(takes: fn(Bounds<Pixels>) -> Bounds<Pixels>) -> impl IntoElement {
    let drawn = move |at: Bounds<Pixels>, window: &mut Window, _: &mut App| {
        let id = window.window_handle().window_id();
        PRESSES.with_borrow_mut(|it| it.answers.entry(id).or_default().push(takes(at)));
    };
    (canvas(drawn, |_, _, _, _| {}).absolute())
        .top_0()
        .left_0()
        .size_full()
}

/// Whether a press on this `card` that asks was a reader's and meant for something else.
pub(crate) fn is_astray(e: &MouseDownEvent, card: Bounds<Pixels>, window: &Window) -> bool {
    if !super::is_on(window) {
        return false;
    }
    let id = window.window_handle().window_id();
    PRESSES.with_borrow(|it| {
        let answers = it.answers.get(&id).map_or(&[][..], Vec::as_slice);
        let mut here = answers.iter().filter(|at| card.contains(&at.center()));
        // (A card whose answers aren't known takes it, as it would from GPUI.)
        let is_known = here.clone().next().is_some();
        let has_moved = it.pointers.get(&id) == Some(&e.position);
        is_known && !has_moved && !here.any(|at| at.contains(&e.position))
    })
}
