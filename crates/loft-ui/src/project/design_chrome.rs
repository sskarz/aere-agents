// Changed for Aere Agents: new here.
//! `a26` full-screen artifact canvas chrome: the quiet top bar over a design, and zoom presets.

use super::artifact::ArtifactView;
use crate::buttons::{self, Fits as _, Tip as _};
use crate::theme::Palette;
#[cfg(all(test, feature = "test-support"))]
use gpui_kit::InteractiveElement as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu};
use gpui_kit::component::{Icon, Sizable as _, h_flex};
use gpui_kit::{
    Anchor, AnyElement, Context, FontWeight, IntoElement as _, ParentElement as _, Styled as _,
    WeakEntity, div, px,
};

/// Side of an icon-only action in the design top bar, in logical px.
pub(crate) const ACTION_SIDE: f32 = 28.;

/// An icon-only action in the design top bar: a fixed square that never shrinks or pads its glyph
/// into a clipped sliver (icon buttons carry their own square size, so `low()`'s horizontal
/// padding would eat into it).
fn action(button: Button) -> Button {
    button
        .small()
        .flex_none()
        .w(px(ACTION_SIDE))
        .h(px(ACTION_SIDE))
        .min_w(px(ACTION_SIDE))
}

/// Percentage presets offered by the standalone bottom-right zoom pill.
pub(super) const ZOOM_PRESETS: [u32; 3] = [50, 100, 200];

/// What the zoom pill shows: its live percentage, or `Fit` before the canvas reports one.
pub(super) fn zoom_pill_label(percent: Option<u32>) -> String {
    match percent {
        Some(percent) => format!("{percent}%"),
        None => "Fit".to_owned(),
    }
}

/// Whether the floating bottom dock and zoom pill show over a design: only a live, interactive
/// design with frames (never a still picture, an empty design, or slides).
pub(super) fn shows_canvas_dock(is_live: bool, has_frames: bool, is_slides: bool) -> bool {
    is_live && has_frames && !is_slides
}

/// The zoom pill's menu rows, in order: `Fit`, then every fixed preset.
pub(super) fn zoom_choices() -> impl Iterator<Item = (String, Option<u32>)> {
    let fit = ("Fit".to_owned(), None);
    let presets = ZOOM_PRESETS
        .into_iter()
        .map(|percent| (format!("{percent}%"), Some(percent)));
    std::iter::once(fit).chain(presets)
}

impl ArtifactView {
    /// The minimal top bar over a live design canvas (`a26`): version + title menu, Play, and
    /// Dials only when the design defines any.
    pub(super) fn design_top_bar(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let view: WeakEntity<Self> = cx.weak_entity();
        let version = self
            .version()
            .or_else(|| self.artifact.as_ref().map(|artifact| artifact.version))
            .unwrap_or(1);
        let title = self.title();
        let left = match &self.renaming {
            Some((field, _)) => div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .child(field.clone())
                .into_any_element(),
            None => {
                let heading = h_flex()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_none()
                            .size(px(24.))
                            .rounded_full()
                            .border_1()
                            .border_color(p.border)
                            .bg(p.muted)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::BOLD)
                            .text_color(p.muted_foreground)
                            .child(version.to_string()),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title.clone()),
                    )
                    .child(
                        Icon::new(IconName::ChevronDown)
                            .xsmall()
                            .flex_none()
                            .text_color(p.muted_foreground),
                    );
                let button = buttons::bare("artifact-title-menu")
                    .low()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .h(px(36.))
                    .px(px(8.))
                    .rounded(px(10.))
                    .accessibility_label(format!("Versions of {title}"));
                #[cfg(all(test, feature = "test-support"))]
                let button = button.debug_selector(|| "versions".into());
                button
                    .child(heading)
                    .dropdown_menu(self.versions_menu(view.clone()))
                    .into_any_element()
            }
        };
        let play = action(self.play_button(cx));
        let dials = (self.hand.dials > 0 && self.is_live()).then(|| {
            let button = action(
                buttons::glyph("design-dials")
                    .icon(IconName::SlidersHorizontal)
                    .tip("Dials"),
            );
            #[cfg(all(test, feature = "test-support"))]
            let button = button.debug_selector(|| "dials".into());
            button.on_click(cx.listener(|this, _, _, cx| this.opens_dials(cx)))
        });
        let share = action(
            buttons::glyph("artifact-share")
                .icon(IconName::Share)
                .tip("Share"),
        );
        #[cfg(all(test, feature = "test-support"))]
        let share = share.debug_selector(|| "share".into());
        let whole = (!self.store.read(cx).artifacts_open).then(|| {
            let button = action(
                buttons::glyph("artifact-full-page")
                    .icon(IconName::ArrowUpRight)
                    .tip(super::made::FULL_PAGE),
            );
            #[cfg(all(test, feature = "test-support"))]
            let button = button.debug_selector(|| "full page".into());
            button.on_click(cx.listener(|this, _, _, cx| {
                let artifact_id = Some(this.id.clone());
                let store = this.store.clone();
                cx.defer(move |cx| {
                    store.update(cx, |_, cx| {
                        cx.emit(crate::store::StoreEvent::OpenArtifactPage { artifact_id });
                    });
                });
            }))
        });
        let more = action(
            buttons::glyph("artifact-more")
                .accessibility_label("More")
                .icon(IconName::Ellipsis),
        );
        #[cfg(all(test, feature = "test-support"))]
        let more = more.debug_selector(|| "more".into());
        let can_save = !self.store.read(cx).is_elsewhere();
        let actions = h_flex()
            .flex_none()
            .items_center()
            .gap(px(6.))
            .child(play)
            .children(dials)
            .child(share.dropdown_menu_with_anchor(
                Anchor::TopRight,
                self.share_menu(view.clone(), can_save),
            ))
            .children(whole)
            .child(more.dropdown_menu_with_anchor(Anchor::TopRight, self.more_menu(view)));
        h_flex()
            .flex_none()
            .w_full()
            .h(px(56.))
            .px(px(18.))
            .gap(px(6.))
            .items_center()
            .child(left)
            .child(actions)
            .into_any_element()
    }

    /// The zoom pill's menu: `Fit`, `50%`, `100%`, `200%`.
    pub(super) fn zoom_menu(
        view: WeakEntity<Self>,
        current: Option<u32>,
    ) -> impl Fn(PopupMenu, &mut gpui_kit::Window, &mut Context<PopupMenu>) -> PopupMenu + 'static
    {
        move |mut menu, _, _| {
            for (label, percent) in zoom_choices() {
                let ask = match percent {
                    Some(percent) => loft_protocol::CanvasAsk::ZoomTo { percent },
                    None => loft_protocol::CanvasAsk::Zoom { by: 0 },
                };
                let checked = current == percent || (percent.is_none() && current.is_none());
                let item = super::artifact::acts(&view, label, move |this, _, cx| {
                    this.asks_canvas(ask.clone(), cx);
                })
                .checked(checked);
                menu = menu.item(item);
            }
            menu
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a26_zoom_pill_shows_percent_or_fit_with_fit_and_three_presets() {
        assert_eq!(zoom_pill_label(None), "Fit");
        assert_eq!(zoom_pill_label(Some(14)), "14%");
        assert_eq!(zoom_pill_label(Some(125)), "125%");
        let labels: Vec<String> = zoom_choices().map(|(label, _)| label).collect();
        assert_eq!(
            labels,
            vec![
                "Fit".to_owned(),
                "50%".to_owned(),
                "100%".to_owned(),
                "200%".to_owned()
            ]
        );
        let percents: Vec<u32> = zoom_choices().filter_map(|(_, pct)| pct).collect();
        assert_eq!(percents, vec![50, 100, 200]);
        assert_eq!(ZOOM_PRESETS, [50, 100, 200]);
    }

    #[test]
    fn a26_dock_and_zoom_pill_hide_on_still_empty_and_slides() {
        assert!(shows_canvas_dock(true, true, false));
        assert!(!shows_canvas_dock(false, true, false), "still picture");
        assert!(!shows_canvas_dock(true, false, false), "empty design");
        assert!(!shows_canvas_dock(true, true, true), "slides");
    }

    #[test]
    fn a26_top_bar_actions_are_fixed_squares_with_room_for_their_glyph() {
        // A 16pt glyph in a fixed square with breathing room on both sides: `low()`'s 9px horizontal
        // padding inside a 24px icon button left only a 6px clipped sliver.
        assert!(ACTION_SIDE >= 24.);
        let chrome = include_str!("design_chrome.rs");
        for button in [
            "buttons::glyph(\"design-dials\")",
            "buttons::glyph(\"artifact-share\")",
            "buttons::glyph(\"artifact-full-page\")",
            "buttons::glyph(\"artifact-more\")",
        ] {
            assert!(chrome.contains(button), "missing {button}");
        }
        assert!(chrome.contains("action(self.play_button(cx))"));
        assert!(!chrome.contains(".low().icon("));
    }
}
