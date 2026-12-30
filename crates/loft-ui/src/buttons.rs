// Changed for Aere Agents: new here.
//! Every button of the app, in the few kinds there are (`docs/buttons.md`). The outline and the shadow belong to a card, never to a button on
//! it, so a button is a plain face:
//!
//! - [`main`], filled with ink: what most people want. One on a card, at its bottom right.
//! - [`sure`]: the same where what follows takes something away, in red.
//! - [`soft`], a light tint: the "no", and other answers.
//! - [`bare`], words without a face until the pointer is there: what a card can also do, at its far left. [`glyph`] is only an icon.
//! - [`stop`]: the same red ring wherever something can be stopped.
//! - [`flat`] and [`pop_up`]: in a row of Settings, or beside a field.
//!
//! `clippy.toml` keeps gpui-kit's own buttons and looks out of the rest of the app.
#![allow(clippy::disallowed_methods)]

use crate::ask::{points, soft_shadow};
use crate::press::ClaimsPress as _;
use crate::reader::Says as _;
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex};
use gpui_kit::{
    App, ClickEvent, ClipboardItem, Div, ElementId, FontWeight, InteractiveElement as _,
    IntoElement, MouseButton, ParentElement as _, SharedString, Stateful,
    StatefulInteractiveElement as _, Styled as _, Window, div, prelude::FluentBuilder as _, px,
};
use std::time::Duration;

/// Between two buttons beside each other.
pub(crate) const GAP: f32 = 6.;
/// Beside a bare button's words.
const BARE: f32 = 9.;

/// A screen reader can press only what takes a click: a button that opens a menu listens for the press alone, so it takes one that does nothing.
fn made(id: impl Into<ElementId>) -> Button {
    let mut button = Button::new(id);
    button.interactivity().on_click(|_, _, _| {});
    button
}

fn faced(id: impl Into<ElementId>) -> Button {
    made(id)
        .cursor_pointer()
        .h(points(32.))
        .px(points(15.))
        .rounded(px(10.))
}

/// The one thing most people want.
pub(crate) fn main(id: impl Into<ElementId>) -> Button {
    faced(id).primary().font_weight(FontWeight::SEMIBOLD)
}

/// The main one of a question about something that goes for good.
pub(crate) fn sure(id: impl Into<ElementId>) -> Button {
    faced(id).danger().font_weight(FontWeight::SEMIBOLD)
}

/// The "no", and other answers.
pub(crate) fn soft(id: impl Into<ElementId>) -> Button {
    faced(id).secondary().font_weight(FontWeight::MEDIUM)
}

/// What can also be done: words, or an icon and words.
pub(crate) fn bare(id: impl Into<ElementId>) -> Button {
    (faced(id).ghost())
        .px(px(BARE))
        .font_weight(FontWeight::MEDIUM)
}

/// One of a few beside each other of which one is on: only that one has a face.
pub(crate) fn pick(id: impl Into<ElementId>, is_on: bool) -> Button {
    let id = id.into();
    match is_on {
        true => soft(id),
        false => bare(id),
    }
}

/// An icon alone, for what everybody knows by its picture. It needs a [`Tip::tip`].
pub(crate) fn glyph(id: impl Into<ElementId>) -> Button {
    made(id).cursor_pointer().ghost()
}

/// The same as tall as [`Fits::on_row`] makes the others.
pub(crate) fn glyph_on_row(id: impl Into<ElementId>) -> Button {
    glyph(id).size(points(28.)).rounded(px(8.))
}

/// In a row of Settings, or beside a field: a plain face with a line of ink.
pub(crate) fn flat(id: impl Into<ElementId>, cx: &App) -> Button {
    let theme = cx.theme();
    let look = ButtonCustomVariant::new(cx)
        // (Its edge. The face is set below.)
        .color(theme.foreground)
        .foreground(theme.foreground)
        .hover(theme.list_hover)
        .active(theme.muted);
    (made(id).cursor_pointer().custom(look))
        .border_1()
        .bg(theme.background)
        .font_weight(FontWeight::MEDIUM)
        .on_row()
}

/// Opens a menu to pick from, in a row of Settings or a form.
pub(crate) fn pop_up(id: impl Into<ElementId>) -> Button {
    (made(id).cursor_pointer())
        .font_weight(FontWeight::MEDIUM)
        .on_row()
        .px(points(11.))
        .dropdown_caret(true)
}

/// A button that is only an icon: what stands beside the pointer is also what a screen reader calls it.
pub(crate) trait Tip: Sized {
    fn tip(self, words: impl Into<SharedString>) -> Self;
}

impl Tip for Button {
    fn tip(self, words: impl Into<SharedString>) -> Self {
        let words = words.into();
        self.accessibility_label(crate::reader::called(&words))
            .tooltip(words)
    }
}

/// How much room a button with words takes ([`glyph_on_row`] is for an icon). On a card it is as tall as the kinds above make it.
pub(crate) trait Fits: Sized {
    /// As tall as a row of Settings or a field has room for.
    fn on_row(self) -> Self;
    /// In a bar, or in a list's row.
    fn low(self) -> Self;
}

impl Fits for Button {
    fn on_row(self) -> Self {
        (self.small().h(points(28.)).px(points(13.))).rounded(px(8.))
    }

    fn low(self) -> Self {
        (self.small().h(points(24.)).px(points(BARE))).rounded(px(7.))
    }
}

/// Stop, the same everywhere: a drawn red ring with a square of ink in it. `side`: how wide it is.
pub(crate) fn stop(
    id: impl Into<ElementId>,
    side: f32,
    tip: &'static str,
    p: &Palette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let hover = p.hover;
    let square = (side * 0.3).round();
    div()
        .id(id)
        .relative()
        .flex_none()
        .size(px(side))
        .rounded_full()
        .bg(p.background)
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(move |d| d.bg(hover))
        .child(crate::ink::ring(p))
        .child(div().size(px(square)).rounded(px(2.)).bg(p.foreground))
        .claims_press()
        .says(crate::reader::called(tip))
        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
        .on_click(on_click)
}

/// Closes a card, at its top right.
pub(crate) fn close(id: impl Into<ElementId>) -> Button {
    glyph(id).small().icon(IconName::X).tip("Close")
}

/// The buttons of a line in a coordinator's chat, as today's app has them there: from the left, the main one first.
pub(crate) fn row_from_left(answers: impl IntoIterator<Item = Button>) -> Div {
    let answers = answers.into_iter().map(crate::reader::press::answers);
    (h_flex().w_full().flex_wrap().gap(px(GAP))).children(answers)
}

/// The row of buttons at the bottom of a card: what it can also do at the far left, the answers at the right, the main one last.
pub(crate) fn row<E: IntoElement, A: IntoElement>(
    extras: impl IntoIterator<Item = E>,
    answers: impl IntoIterator<Item = A>,
) -> Div {
    let extras: Vec<_> = (extras.into_iter())
        .map(crate::reader::press::answers)
        .collect();
    let answers = answers.into_iter().map(crate::reader::press::answers);
    h_flex()
        .w_full()
        .flex_wrap()
        .justify_end()
        .gap(px(GAP))
        .children((!extras.is_empty()).then(|| {
            // (The words stand at the edge, not the face the pointer brings.)
            // Without room for all on one line the answers stand below, and never on top of them.
            (h_flex().flex_wrap().max_w_full())
                .ml(px(-BARE))
                .mr_auto()
                .gap(px(GAP))
                .children(extras)
        }))
        .child(
            h_flex()
                .flex_wrap()
                .justify_end()
                .max_w_full()
                .gap(px(GAP))
                .children(answers),
        )
}

/// The strip of buttons that lies on a picture, at its bottom: icons, then the main one. It goes into the (`relative`) picture.
pub(crate) fn dock<B: IntoElement>(all: impl IntoIterator<Item = B>, p: &Palette) -> Div {
    on_picture(strip(all, p))
}

fn strip<B: IntoElement>(all: impl IntoIterator<Item = B>, p: &Palette) -> Div {
    h_flex()
        .relative()
        .occlude()
        .p(px(5.))
        .gap(px(4.))
        .rounded(px(14.))
        .bg(p.background)
        .border_1()
        .border_color(p.border)
        .shadow(soft_shadow(p.dark))
        .children(all)
}

fn on_picture(strip: Div) -> Div {
    div()
        .absolute()
        .bottom(px(12.))
        .left_0()
        .w_full()
        .flex()
        .justify_center()
        .child(strip)
}

/// A [`dock`] that shows while the pointer is on the picture (`group`), or the keyboard on one of its buttons. A press on the picture
/// does what its main button does.
pub(crate) fn hidden_dock<B: IntoElement>(
    group: &'static str,
    all: impl IntoIterator<Item = B>,
    p: &Palette,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let keys = window.use_keyed_state(group, cx, |_, cx| cx.focus_handle());
    let keys = keys.read(cx).clone().tab_stop(false);
    // (`in_focus` is for what lies in the focused element, not around it.)
    let shows = window.last_input_was_touch() || keys.contains_focused(window, cx);
    let strip = (strip(all, p).track_focus(&keys))
        // (A press between the buttons takes the keyboard from nobody.)
        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
        .when(!shows, |d| d.opacity(0.))
        // The strip covers the picture, which the pointer has left once it is on the strip.
        .group_hover(group, |d| d.opacity(1.))
        .hover(|d| d.opacity(1.));
    on_picture(strip)
}

/// Which copy button was pressed last, and when.
static COPIED: std::sync::Mutex<Option<(String, web_time::Instant)>> = std::sync::Mutex::new(None);
/// How long a button says that it worked.
const DONE_STAYS: Duration = Duration::from_millis(1600);

/// Whether the copy button `id` was just pressed: it says so for a moment.
pub(crate) fn just_copied(id: &str) -> bool {
    let last = COPIED.lock().ok().and_then(|copied| copied.clone());
    last.is_some_and(|(last, at)| last == id && at.elapsed() < DONE_STAYS)
}

pub(crate) fn mark_copied(id: String, window: &mut Window, cx: &mut App) {
    if let Ok(mut copied) = COPIED.lock() {
        *copied = Some((id, web_time::Instant::now()));
    }
    window.refresh();
    // Itself again afterwards.
    cx.spawn(async move |cx| {
        cx.background_executor().timer(DONE_STAYS).await;
        cx.update(|cx| cx.refresh_windows());
    })
    .detach();
}

/// What a copy button shows: `words`, or for a moment that it worked.
pub(crate) fn copy_face(id: &str, words: &'static str) -> (IconName, &'static str) {
    match just_copied(id) {
        true => (IconName::Check, "Copied"),
        false => (IconName::Copy, words),
    }
}

/// A button that copies `text` and says on itself that it did. `id`: `button`'s own.
pub(crate) fn copies(
    button: Button,
    id: impl Into<String>,
    words: &'static str,
    text: impl Fn() -> String + 'static,
) -> Button {
    let id = id.into();
    let (icon, words) = copy_face(&id, words);
    (button.icon(icon).label(words)).on_click(move |_, window, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(text()));
        mark_copied(id.clone(), window, cx);
    })
}

/// The same as an icon alone. `words`: what it copies.
pub(crate) fn copy_glyph(
    id: impl Into<String>,
    words: &'static str,
    text: impl Fn() -> String + 'static,
) -> Button {
    let id = id.into();
    let (icon, words) = copy_face(&id, words);
    let button = glyph(SharedString::from(id.clone())).xsmall();
    (button.icon(icon).tip(words)).on_click(move |_, window, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(text()));
        mark_copied(id.clone(), window, cx);
    })
}

#[cfg(all(test, feature = "test-support"))]
mod tests {
    use super::*;
    use crate::theme::Palette;
    use gpui_kit::{Context, Modifiers, Render, TestAppContext, VisualTestContext};

    #[derive(Default)]
    struct Card(bool);

    impl Render for Card {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let p = Palette::of(cx);
            let named = |look: fn(&'static str) -> Button, name: &'static str| {
                look(name).label(name).debug_selector(move || name.into())
            };
            let copy = copies(named(soft, "copy"), "copy", "Copy", || "it".into());
            let answers = [named(soft, "no"), copy, named(main, "yes")];
            let opens = cx.listener(|this, _, _, _| this.0 = true);
            let open = named(main, "open").on_click(opens);
            let dock = hidden_dock("picture", [open], &p, window, cx);
            let picture = div().id("picture").group("picture").relative();
            div()
                .w(px(500.))
                .child(row([named(bare, "extra")], answers))
                .child(picture.size(px(300.)).child(dock))
                .child(div().w(px(330.)).child(row(
                    [named(bare, "narrow extra")],
                    [named(soft, "narrow no"), named(main, "narrow yes")],
                )))
        }
    }

    #[gpui_kit::test]
    fn each_button_is_where_it_belongs(cx: &mut TestAppContext) {
        cx.update(gpui_kit::component::init);
        let (card, cx) = cx.add_window_view(|_, _| Card::default());
        let at = |cx: &mut VisualTestContext, name| cx.debug_bounds(name).unwrap();
        let (extra, no, yes) = (at(cx, "extra"), at(cx, "no"), at(cx, "yes"));
        assert!(extra.left() <= px(0.) && extra.right() < no.left());
        assert!(no.right() < yes.left() && yes.right() == px(500.));
        assert_eq!((no.top(), no.size.height), (yes.top(), yes.size.height));
        // Without room for all, what else can be done stands above the answers.
        let [extra, no, yes] = ["narrow extra", "narrow no", "narrow yes"].map(|name| at(cx, name));
        assert!(extra.bottom() <= no.top() && yes.right() == px(330.));
        assert!(no.right() < yes.left() && no.left() >= px(0.));
        // A press where the dock is works, whether it was seen before or not.
        let open = at(cx, "open");
        assert!((open.center().x - px(150.)).abs() < px(1.));
        cx.simulate_click(open.center(), Modifiers::default());
        assert!(card.read_with(cx, |card, _| card.0));
        // What was copied is said on the button.
        assert!(!just_copied("copy"));
        let copy = at(cx, "copy").center();
        cx.simulate_click(copy, Modifiers::default());
        assert!(just_copied("copy") && copy_face("copy", "Copy").1 == "Copied");
        let copied = cx.read_from_clipboard().and_then(|it| it.text());
        assert_eq!(copied.as_deref(), Some("it"));
    }
}
