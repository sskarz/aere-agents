// Changed for Aere Agents: new here.
//! Floating canvas controls for designs (`a26` icon dock + zoom pill) and documents (`a21`).

use super::artifact::ArtifactView;
use super::design_chrome::{shows_canvas_dock, zoom_pill_label};
use crate::buttons;
use crate::press::ClaimsPress as _;
use crate::reader::Says as _;
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::component::{Icon, h_flex};
use gpui_kit::{
    Anchor, AnyElement, Context, Entity, FontWeight, InteractiveElement as _, IntoElement as _,
    MouseButton, ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _,
    div, prelude::FluentBuilder as _, px, svg,
};
use loft_protocol::{ArtifactComment, ArtifactKind, CanvasAsk, CanvasMode};

/// Converts a zoom factor (`1.0` = `100%`) to a bounded display percentage.
pub(crate) fn zoom_percent(zoom: f32) -> u32 {
    if !zoom.is_finite() {
        return 100;
    }
    (zoom * 100.).round().clamp(3., 1000.) as u32
}

/// How many open comments the floating palette badge should display.
pub(crate) fn palette_comment_count(is_design: bool, comments: &[ArtifactComment]) -> usize {
    if is_design {
        comments.len()
    } else {
        comments.iter().filter(|c| c.sent.is_none()).count()
    }
}

/// Bottom offset (in logical px) for the floating design dock. The canvas no longer draws a
/// legacy toolbar under it (`a26`), so the dock sits at the same height in every mode.
pub(crate) const DOCK_BOTTOM: f32 = 16.;

/// An undo or redo button in the floating dock: dimmed and inert while that history is empty.
fn history_button(
    id: &'static str,
    label: &'static str,
    icon: IconName,
    enabled: bool,
    p: &Palette,
    cx: &mut Context<ArtifactView>,
    ask: CanvasAsk,
) -> AnyElement {
    let btn = div()
        .id(id)
        .flex_none()
        .w(px(36.))
        .h(px(32.))
        .rounded(px(9.))
        .flex()
        .items_center()
        .justify_center()
        .when(enabled, |d| {
            d.cursor_pointer()
                .text_color(p.muted_foreground)
                .hover(|d| d.bg(p.hover).text_color(p.foreground))
        })
        .when(!enabled, |d| d.text_color(p.faint_foreground))
        .says(label)
        .child(Icon::new(icon).size(px(15.)))
        .claims_press()
        .on_click(cx.listener(move |this, _, _, cx| {
            if enabled {
                this.asks_canvas(ask.clone(), cx);
            }
        }));
    #[cfg(all(test, feature = "test-support"))]
    let btn = btn.debug_selector(move || format!("{id} {}", if enabled { "on" } else { "off" }));
    btn.into_any_element()
}

impl ArtifactView {
    /// Floating controls over the canvas:
    /// - Live interactive designs with frames: compact bottom-center icon dock + standalone
    ///   bottom-right zoom pill.
    /// - Documents: compact comment pill and browser zoom controls.
    pub(super) fn floating_mode_palette(
        &self,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let is_design = self.is_design();
        let is_slides = self.is_slides();
        let is_doc = self.kind() == Some(ArtifactKind::Doc);
        if is_design {
            if self.hand.playing.is_some() || self.hand.presenting.is_some() {
                return None;
            }
            if !shows_canvas_dock(self.is_live(), self.hand.has_frames, is_slides) {
                return None;
            }
            return Some(self.design_controls(p, cx));
        }
        if !is_doc {
            return None;
        }
        Some(self.doc_controls(p, cx))
    }

    fn design_controls(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let current = self.hand.mode;
        let comment_count = palette_comment_count(true, &self.comments.all);
        let badge = |count: usize| {
            (count > 0).then(|| {
                let text = if count > 99 {
                    "99+".to_owned()
                } else {
                    count.to_string()
                };
                div()
                    .id("canvas-comment-badge")
                    .absolute()
                    .top(px(-3.))
                    .right(px(-3.))
                    .min_w(px(15.))
                    .h(px(15.))
                    .px(px(3.5))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(p.red)
                    .border_1()
                    .border_color(p.background)
                    .text_size(px(9.5))
                    .line_height(px(9.5))
                    .font_weight(FontWeight::BOLD)
                    .text_color(p.background)
                    .child(text)
            })
        };
        let mode_icon = |mode: CanvasMode, active: bool| {
            let color = if active { p.accent } else { p.muted_foreground };
            match mode {
                CanvasMode::Interact => svg()
                    .path("canvas/cursor.svg")
                    .size(px(16.))
                    .text_color(color)
                    .into_any_element(),
                CanvasMode::Edit => Icon::new(IconName::Pencil)
                    .size(px(15.))
                    .text_color(color)
                    .into_any_element(),
                CanvasMode::Comment => Icon::new(IconName::MessageSquare)
                    .size(px(15.))
                    .text_color(color)
                    .into_any_element(),
            }
        };
        let modes: &[CanvasMode] = &[CanvasMode::Interact, CanvasMode::Edit, CanvasMode::Comment];
        let mut buttons: Vec<AnyElement> = Vec::new();
        for &mode in modes {
            let active = current == mode;
            let accessible = match (mode, comment_count) {
                (CanvasMode::Interact, _) => "Interact mode".to_owned(),
                (CanvasMode::Edit, _) => "Edit mode".to_owned(),
                (CanvasMode::Comment, 0) => "Comment mode".to_owned(),
                (CanvasMode::Comment, 1) => "Comment mode, 1 comment".to_owned(),
                (CanvasMode::Comment, n) => format!("Comment mode, {n} comments"),
            };
            let btn = div()
                .id(SharedString::from(format!("canvas-mode-{}", mode.as_str())))
                .relative()
                .flex_none()
                .w(px(36.))
                .h(px(32.))
                .rounded(px(9.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .when(active, |d| d.bg(p.accent_soft).text_color(p.accent))
                .when(!active, |d| {
                    d.text_color(p.muted_foreground)
                        .hover(|d| d.bg(p.hover).text_color(p.foreground))
                })
                .says(accessible)
                .picked(active)
                .child(mode_icon(mode, active))
                .when(mode == CanvasMode::Comment, |d| {
                    d.children(badge(comment_count))
                })
                .claims_press()
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.set_mode(mode, window, cx);
                }));
            #[cfg(all(test, feature = "test-support"))]
            let btn = btn.debug_selector(move || format!("canvas mode {}", mode.as_str()));
            buttons.push(btn.into_any_element());
        }
        if current == CanvasMode::Edit {
            buttons.push(
                div()
                    .flex_none()
                    .w(px(1.))
                    .h(px(18.))
                    .mx(px(2.))
                    .bg(p.border)
                    .into_any_element(),
            );
            buttons.push(history_button(
                "canvas-undo",
                "Undo",
                IconName::Undo2,
                self.hand.can_undo,
                p,
                cx,
                CanvasAsk::Undo,
            ));
            buttons.push(history_button(
                "canvas-redo",
                "Redo",
                IconName::Redo2,
                self.hand.can_redo,
                p,
                cx,
                CanvasAsk::Redo,
            ));
        }
        let dock = h_flex()
            .id("canvas-mode-palette")
            .relative()
            .flex_none()
            .h(px(40.))
            .px(px(4.))
            .gap(px(2.))
            .items_center()
            .rounded(px(13.))
            .bg(p.elevated)
            .border_1()
            .border_color(p.border)
            .shadow_sm()
            .occlude()
            .claims_press()
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .children(buttons);
        #[cfg(all(test, feature = "test-support"))]
        let dock = dock.debug_selector(|| "canvas mode palette".into());
        let center = h_flex()
            .absolute()
            .bottom(px(DOCK_BOTTOM))
            .left_0()
            .right_0()
            .justify_center()
            .child(dock);

        div()
            .absolute()
            .inset_0()
            .child(center)
            .child(self.zoom_pill(p, cx))
            .into_any_element()
    }

    fn zoom_pill(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let current = self.hand.canvas_zoom_pct;
        let label = zoom_pill_label(current);
        let view = cx.weak_entity();
        let button = buttons::pop_up("canvas-zoom-pill")
            .h(px(34.))
            .px(px(12.))
            .rounded(px(10.))
            .border_1()
            .border_color(p.border)
            .bg(p.elevated)
            .font_family(p.mono.clone())
            .text_size(px(12.))
            .font_weight(FontWeight::SEMIBOLD)
            .label(SharedString::from(label));
        #[cfg(all(test, feature = "test-support"))]
        let button = button.debug_selector(move || match current {
            Some(pct) => format!("canvas zoom {pct}%"),
            None => "canvas zoom fit".to_owned(),
        });
        let button =
            button.dropdown_menu_with_anchor(Anchor::BottomRight, Self::zoom_menu(view, current));
        let pill = div()
            .absolute()
            .bottom(px(18.))
            .right(px(18.))
            .child(button);
        #[cfg(all(test, feature = "test-support"))]
        let pill = pill.debug_selector(|| "canvas zoom pill".into());
        pill.into_any_element()
    }

    fn doc_controls(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let comment_count = palette_comment_count(false, &self.comments.all);
        let active = self.comments.is_on;
        let accessible = match comment_count {
            0 => "Comment".to_owned(),
            1 => "Comment, 1 open comment".to_owned(),
            n => format!("Comment, {n} open comments"),
        };
        let btn = div()
            .id("artifact-comment")
            .relative()
            .flex_none()
            .w(px(34.))
            .h(px(30.))
            .rounded(px(15.))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .when(active, |d| d.bg(p.foreground))
            .when(!active, |d| d.hover(|d| d.bg(p.hover)))
            .says(accessible)
            .picked(active)
            .child(
                Icon::new(IconName::MessageSquare)
                    .size(px(14.))
                    .text_color(if active {
                        p.background
                    } else {
                        p.muted_foreground
                    }),
            )
            .when(comment_count > 0, |d| {
                let text = if comment_count > 99 {
                    "99+".to_owned()
                } else {
                    comment_count.to_string()
                };
                d.child(
                    div()
                        .id("canvas-comment-badge")
                        .absolute()
                        .top(px(-3.))
                        .right(px(-3.))
                        .min_w(px(15.))
                        .h(px(15.))
                        .px(px(3.5))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(p.red)
                        .border_1()
                        .border_color(p.background)
                        .text_size(px(9.5))
                        .line_height(px(9.5))
                        .font_weight(FontWeight::BOLD)
                        .text_color(p.background)
                        .child(text),
                )
            })
            .claims_press()
            .on_click(cx.listener(|this, _, window, cx| this.toggle_comments(window, cx)));
        #[cfg(all(test, feature = "test-support"))]
        let btn = btn.debug_selector(|| "comment".into());

        let page = self.page().cloned();
        let zoom_pct = page
            .as_ref()
            .map_or(100, |page| zoom_percent(page.read(cx).zoom()));
        let zoom_text = format!("{zoom_pct}%");
        let (page_out, page_reset, page_in) = (page.clone(), page.clone(), page);
        let has_page = page_reset.is_some();
        let zoom_btn =
            |id: &'static str,
             icon: IconName,
             label: &'static str,
             dir: i32,
             target: Option<Entity<crate::panel::page::PageView>>| {
                let btn = div()
                    .id(id)
                    .flex_none()
                    .size(px(22.))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(if has_page {
                        p.muted_foreground
                    } else {
                        p.faint_foreground
                    })
                    .when(has_page, |d| {
                        d.cursor_pointer()
                            .hover(|d| d.bg(p.hover).text_color(p.foreground))
                    })
                    .says(label)
                    .child(Icon::new(icon).size(px(12.)))
                    .claims_press()
                    .on_click(move |_, _, cx| {
                        if let Some(page) = &target {
                            page.update(cx, |page, cx| page.zoom_by(dir, cx));
                        }
                    });
                #[cfg(all(test, feature = "test-support"))]
                let btn = btn.debug_selector(move || id.into());
                btn
            };
        let label = format!("Reset zoom, currently {zoom_text}");
        let readout = div()
            .id("canvas-zoom-reset")
            .flex_none()
            .px(px(4.))
            .h(px(22.))
            .rounded(px(6.))
            .flex()
            .items_center()
            .justify_center()
            .font_family(p.mono.clone())
            .text_size(px(11.))
            .font_weight(FontWeight::BOLD)
            .text_color(p.muted_foreground)
            .when(has_page, |d| {
                d.cursor_pointer()
                    .hover(|d| d.bg(p.hover).text_color(p.foreground))
            })
            .says(label)
            .child(zoom_text)
            .claims_press()
            .on_click(move |_, _, cx| {
                if let Some(page) = &page_reset {
                    page.update(cx, |page, cx| page.zoom_by(0, cx));
                }
            });
        #[cfg(all(test, feature = "test-support"))]
        let readout = readout.debug_selector(|| "canvas-zoom-reset".into());

        let capsule = h_flex()
            .id("canvas-mode-palette")
            .relative()
            .flex_none()
            .h(px(38.))
            .px(px(4.))
            .gap(px(2.))
            .items_center()
            .rounded(px(19.))
            .bg(p.background)
            .border(px(1.9))
            .border_color(p.foreground)
            .occlude()
            .claims_press()
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .child(btn)
            .child(
                div()
                    .flex_none()
                    .w(px(1.5))
                    .h(px(18.))
                    .mx(px(4.))
                    .bg(p.border),
            )
            .child(
                h_flex()
                    .flex_none()
                    .items_center()
                    .gap(px(1.))
                    .pr(px(3.))
                    .child(zoom_btn(
                        "canvas-zoom-out",
                        IconName::Minus,
                        "Zoom out",
                        -1,
                        page_out,
                    ))
                    .child(readout)
                    .child(zoom_btn(
                        "canvas-zoom-in",
                        IconName::Plus,
                        "Zoom in",
                        1,
                        page_in,
                    ))
                    .into_any_element(),
            );
        #[cfg(all(test, feature = "test-support"))]
        let capsule = capsule.debug_selector(|| "canvas mode palette".into());
        h_flex()
            .absolute()
            .bottom(px(16.))
            .left_0()
            .right_0()
            .justify_center()
            .child(capsule)
            .into_any_element()
    }
}
