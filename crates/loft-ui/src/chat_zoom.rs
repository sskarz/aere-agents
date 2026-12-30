// Changed for Aere Agents: new here.
//! How big the chats are drawn: ⌘+, ⌘− and ⌘0 (`[ui] chat_zoom`). One size for every chat, in every window, kept when the app is
//! closed.
//!
//! What a chat says is sized in `rem`, so `drawn` gives the elements in it a larger one. A size in pixels comes from `palette` or is multiplied. The
//! message box's words, a new chat's page and the width of the column grow along. Not the buttons and choices of the box, the header
//! and the menus: they are the window's.

use crate::reader::Says as _;
use crate::theme::{AppearanceState, Palette};
use gpui_kit::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId,
    InteractiveElement as _, IntoElement, LayoutId, ParentElement as _, Pixels, Styled as _,
    Window, div, px, rems,
};
use loft_config::SettingValue;

/// A page's steps, without those a chat has no use for: its words are small to begin with, and its column is narrow.
const LEAST: f32 = 0.75;
const MOST: f32 = 2.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    In,
    Out,
    Actual,
}

/// 1 is 100 %.
pub(crate) fn of(cx: &App) -> f32 {
    let kept = cx.try_global::<AppearanceState>();
    kept.map_or(1., |state| held(state.chat_zoom()))
}

/// Whatever somebody wrote there by hand.
fn held(zoom: f32) -> f32 {
    match zoom.is_finite() && zoom > 0. {
        true => zoom.clamp(LEAST, MOST),
        false => 1.,
    }
}

fn next(zoom: f32, step: Step) -> f32 {
    let steps = crate::panel::page::ZOOM_STEPS;
    match step {
        Step::Actual => 1.,
        Step::In => (steps.into_iter())
            .find(|it| *it > zoom + 0.005)
            .unwrap_or(MOST),
        Step::Out => (steps.into_iter().rev())
            .find(|it| *it < zoom - 0.005)
            .unwrap_or(LEAST),
    }
    .clamp(LEAST, MOST)
}

/// One step bigger or smaller, or as they were. The size now.
pub(crate) fn change(step: Step, cx: &mut App) -> f32 {
    let before = of(cx);
    let now = next(before, step);
    if (now - before).abs() > 0.001 {
        let value = match (now - 1.).abs() < 0.001 {
            true => SettingValue::Unset,
            // (As it is said: 1.1, not 1.10000002.)
            false => SettingValue::Float((f64::from(now) * 100.).round() / 100.),
        };
        crate::theme::keep_chat_zoom(now, value, cx);
    }
    now
}

/// "110 %"
pub(crate) fn said(zoom: f32) -> String {
    format!("{} %", (zoom * 100.).round())
}

/// The colours and measures for what is drawn in a chat.
pub(crate) fn palette(p: &Palette, cx: &App) -> Palette {
    let zoom = of(cx);
    Palette {
        mono_size: p.mono_size * zoom,
        content_width: p.content_width * zoom,
        ..p.clone()
    }
}

/// A chat's rows, or whatever else stands in it, at the chats' size. (Not one in another.)
pub(crate) fn drawn(child: impl IntoElement, cx: &App) -> Zoomed {
    let zoom = of(cx);
    Zoomed {
        child: div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .w_full()
            // (What the window's own words are sized by.)
            .text_size(rems(1.))
            .child(child)
            .into_any_element(),
        zoom,
    }
}

pub(crate) struct Zoomed {
    child: AnyElement,
    zoom: f32,
}

impl Zoomed {
    /// Every element in it asks the window how large a `rem` is, in each of the three steps.
    fn with<R>(
        &mut self,
        window: &mut Window,
        does: impl FnOnce(&mut AnyElement, &mut Window) -> R,
    ) -> R {
        let size = window.rem_size() * self.zoom;
        let child = &mut self.child;
        window.with_rem_size(Some(size), |window| does(child, window))
    }
}

impl IntoElement for Zoomed {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Zoomed {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let id = self.with(window, |child, window| child.request_layout(window, cx));
        (id, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.with(window, |child, window| child.prepaint(window, cx));
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.with(window, |child, window| child.paint(window, cx));
    }
}

/// So long "110 %" stands over the chats.
const SHOWN: std::time::Duration = std::time::Duration::from_millis(1500);

impl crate::workspace::WorkspaceView {
    /// ⌘+, ⌘− and ⌘0, whatever has the keyboard. Nothing where no chat is in view.
    pub(crate) fn zoom_chats(&mut self, step: Step, cx: &mut gpui_kit::Context<Self>) {
        if !self.has_chat_in_view(cx) {
            return cx.propagate();
        }
        change(step, cx);
        self.zoom_shown = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SHOWN).await;
            _ = this.update(cx, |this, cx| {
                this.zoom_shown = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(crate) fn zoom_card(&self, p: &Palette, cx: &App) -> Option<AnyElement> {
        self.zoom_shown.as_ref()?;
        let size = said(of(cx));
        let card = div()
            .relative()
            .w(px(96.))
            .h(px(40.))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(14.))
            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
            .child(crate::ink::sheet(p.foreground, p))
            .child(
                div()
                    .id("zoom")
                    .relative()
                    .reads(size.clone())
                    .child(size.clone()),
            );
        #[cfg(all(test, feature = "test-support"))]
        let card = card.debug_selector(move || format!("zoom {size}"));
        let over = div().absolute().top(px(14.)).left_0().right_0();
        Some(over.flex().justify_center().child(card).into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_steps_are_a_pages_between_75_and_200() {
        let mut zoom = 1.;
        let mut up = vec![];
        for _ in 0..7 {
            zoom = next(zoom, Step::In);
            up.push(zoom);
        }
        assert_eq!(up, [1.1, 1.25, 1.5, 1.75, 2., 2., 2.]);
        zoom = 1.;
        let down = [(); 5].map(|_| {
            zoom = next(zoom, Step::Out);
            zoom
        });
        assert_eq!(down, [0.9, 0.8, 0.75, 0.75, 0.75]);
        assert_eq!(next(1.75, Step::Actual), 1.);
        // Between two steps, written by hand.
        assert_eq!(next(1.2, Step::In), 1.25);
        assert_eq!(next(1.2, Step::Out), 1.1);
    }

    #[test]
    fn what_was_written_by_hand_is_held_to_the_ends() {
        for (written, is) in [(0., 1.), (-3., 1.), (f32::NAN, 1.), (9., 2.), (0.1, 0.75)] {
            assert_eq!(held(written), is);
        }
        assert_eq!(said(1.1), "110 %");
        assert_eq!(said(0.75), "75 %");
    }
}
