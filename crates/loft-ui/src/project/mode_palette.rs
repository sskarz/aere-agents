// Changed for Aere Agents: new here.
//! Compact floating bottom tool palette (`a21` Option C) for designs, slides, and documents.

use super::artifact::ArtifactView;
use crate::press::ClaimsPress as _;
use crate::reader::Says as _;
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, h_flex};
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, Context, Entity, FontWeight, InteractiveElement as _,
    IntoElement as _, MouseButton, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, checkerboard, div, ease_out_quint,
    prelude::FluentBuilder as _, px, svg,
};
use loft_protocol::{ArtifactComment, ArtifactKind, CanvasAsk, CanvasMode};
use std::time::Duration;

/// Converts a zoom factor (`1.0` = `100%`) to a bounded display percentage.
pub(crate) fn zoom_percent(zoom: f32) -> u32 {
    if !zoom.is_finite() {
        return 100;
    }
    (zoom * 100.).round().clamp(3., 1000.) as u32
}

/// How many open comments the floating palette badge should display.
/// On design/slides canvases comments are sent immediately and removed when resolved;
/// on documents (and other artifacts) comments remain open until sent.
pub(crate) fn palette_comment_count(is_design: bool, comments: &[ArtifactComment]) -> usize {
    if is_design {
        comments.len()
    } else {
        comments.iter().filter(|c| c.sent.is_none()).count()
    }
}

/// Active mode shown in the floating bottom palette (`Slides` defaults to `Edit`).
pub(crate) fn effective_palette_mode(is_slides: bool, mode: CanvasMode) -> CanvasMode {
    if is_slides && mode == CanvasMode::Interact {
        CanvasMode::Edit
    } else {
        mode
    }
}

/// Bottom offset (in logical px) for the floating mode palette.
/// Lifts above the canvas JS `.tools` bar (`bottom: 18px; height: 46px`) when Edit or Comment
/// tools are shown on designs/slides so the two bars never overlap.
pub(crate) fn palette_bottom_offset(is_design: bool, effective_mode: CanvasMode) -> f32 {
    if is_design && effective_mode != CanvasMode::Interact {
        72.
    } else {
        16.
    }
}

impl ArtifactView {
    /// Compact floating bottom tool palette (`a21` Option C):
    /// - Design (live): `Interact` · `Edit` · `Comment` (badge) | active mode label + zoom readout/controls.
    /// - Slides (live): `Edit` · `Comment` (badge) | active mode label + zoom readout/controls.
    /// - Doc: `Comment` (badge) | zoom readout/controls.
    pub(super) fn floating_mode_palette(
        &self,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let is_design = self.is_design();
        let is_slides = self.is_slides();
        let is_doc = self.kind() == Some(ArtifactKind::Doc);
        if is_design {
            if !self.is_live() || self.hand.playing.is_some() || self.hand.presenting.is_some() {
                return None;
            }
        } else if !is_doc {
            return None;
        }

        let current = effective_palette_mode(is_slides, self.hand.mode);
        let comment_count = palette_comment_count(is_design, &self.comments.all);
        let bottom = palette_bottom_offset(is_design, current);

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
            let color = if active {
                p.background
            } else {
                p.muted_foreground
            };
            match mode {
                CanvasMode::Interact => svg()
                    .path("canvas/cursor.svg")
                    .size(px(15.))
                    .text_color(color)
                    .into_any_element(),
                CanvasMode::Edit => Icon::new(IconName::Pencil)
                    .size(px(14.))
                    .text_color(color)
                    .into_any_element(),
                CanvasMode::Comment => Icon::new(IconName::MessageSquare)
                    .size(px(14.))
                    .text_color(color)
                    .into_any_element(),
            }
        };

        let mut mode_buttons: Vec<AnyElement> = Vec::new();
        if is_design {
            let modes: &[CanvasMode] = if is_slides {
                &[CanvasMode::Edit, CanvasMode::Comment]
            } else {
                &[CanvasMode::Interact, CanvasMode::Edit, CanvasMode::Comment]
            };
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
                mode_buttons.push(btn.into_any_element());
            }
        } else {
            // Document: single Comment toggle pill with open-comment badge.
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
                .child(mode_icon(CanvasMode::Comment, active))
                .children(badge(comment_count))
                .claims_press()
                .on_click(cx.listener(|this, _, window, cx| {
                    this.toggle_comments(window, cx);
                }));
            #[cfg(all(test, feature = "test-support"))]
            let btn = btn.debug_selector(|| "comment".into());
            mode_buttons.push(btn.into_any_element());
        }

        let mode_label = if is_design {
            match current {
                CanvasMode::Interact => Some("Interact"),
                CanvasMode::Edit => Some("Edit"),
                CanvasMode::Comment => Some("Comment"),
            }
        } else if self.comments.is_on {
            Some("Comment")
        } else {
            None
        };

        // For designs/slides in Interact mode, canvas-parts.js hides its `.tools` bar,
        // so show canvas zoom/fit actions (`CanvasAsk::Zoom`) right inside this palette.
        // In Edit/Comment mode (and Slides), `.tools` already shows the live canvas zoom
        // percentage and controls below, so avoid duplicating zoom controls.
        // Documents have no canvas zoom bar and keep browser `PageView` zoom readout/controls.
        let zoom_section: Option<AnyElement> = if !is_design {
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

            let zoom_readout = {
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
                readout
            };

            Some(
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
                    .child(zoom_readout)
                    .child(zoom_btn(
                        "canvas-zoom-in",
                        IconName::Plus,
                        "Zoom in",
                        1,
                        page_in,
                    ))
                    .into_any_element(),
            )
        } else if current == CanvasMode::Interact {
            let canvas_zoom_btn =
                |id: &'static str, icon: IconName, label: &'static str, by: i32| {
                    let btn = div()
                        .id(id)
                        .flex_none()
                        .size(px(22.))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .text_color(p.muted_foreground)
                        .hover(|d| d.bg(p.hover).text_color(p.foreground))
                        .says(label)
                        .child(Icon::new(icon).size(px(12.)))
                        .claims_press()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.asks_canvas(CanvasAsk::Zoom { by }, cx);
                        }));
                    #[cfg(all(test, feature = "test-support"))]
                    let btn = btn.debug_selector(move || id.into());
                    btn
                };
            let fit_btn = {
                let canvas_zoom_pct = self.hand.canvas_zoom_pct;
                let canvas_zoom_text = match canvas_zoom_pct {
                    Some(pct) => format!("{pct}%"),
                    None => "Fit".to_owned(),
                };
                let label = match canvas_zoom_pct {
                    Some(pct) => format!("Fit canvas, currently {pct}%"),
                    None => "Fit canvas".to_owned(),
                };
                let readout = div().child(canvas_zoom_text);
                #[cfg(all(test, feature = "test-support"))]
                let readout = readout.debug_selector(move || match canvas_zoom_pct {
                    Some(pct) => format!("canvas zoom {pct}%"),
                    None => "canvas zoom fit".to_owned(),
                });
                let btn = div()
                    .id("canvas-zoom-reset")
                    .flex_none()
                    .px(px(5.))
                    .h(px(22.))
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .font_family(p.mono.clone())
                    .text_size(px(11.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(p.muted_foreground)
                    .hover(|d| d.bg(p.hover).text_color(p.foreground))
                    .says(label)
                    .child(readout)
                    .claims_press()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.asks_canvas(CanvasAsk::Zoom { by: 0 }, cx);
                    }));
                #[cfg(all(test, feature = "test-support"))]
                let btn = btn.debug_selector(|| "canvas-zoom-reset".into());
                btn
            };
            Some(
                h_flex()
                    .flex_none()
                    .items_center()
                    .gap(px(1.))
                    .pr(px(3.))
                    .child(canvas_zoom_btn(
                        "canvas-zoom-out",
                        IconName::Minus,
                        "Zoom out",
                        -1,
                    ))
                    .child(fit_btn)
                    .child(canvas_zoom_btn(
                        "canvas-zoom-in",
                        IconName::Plus,
                        "Zoom in",
                        1,
                    ))
                    .into_any_element(),
            )
        } else {
            None
        };

        let anim_key = (
            "canvas-mode-palette",
            if is_design {
                current as usize + 1
            } else {
                usize::from(self.comments.is_on)
            },
        );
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
            .children(mode_buttons)
            .when(mode_label.is_some() || zoom_section.is_some(), |d| {
                d.child(
                    div()
                        .flex_none()
                        .w(px(1.5))
                        .h(px(18.))
                        .mx(px(4.))
                        .bg(p.border),
                )
            })
            .when_some(mode_label, |d, label| {
                d.child(
                    div()
                        .flex_none()
                        .pl(px(2.))
                        .pr(if zoom_section.is_some() {
                            px(4.)
                        } else {
                            px(8.)
                        })
                        .text_size(px(12.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(p.foreground)
                        .child(label),
                )
            })
            .children(zoom_section);
        #[cfg(all(test, feature = "test-support"))]
        let capsule = capsule.debug_selector(|| "canvas mode palette".into());

        // Checkerboard hard ink shadow matching `a21` Option C (`3px` offset).
        let wrapped = div()
            .relative()
            .flex_none()
            .child(
                div()
                    .absolute()
                    .top(px(3.))
                    .left(px(3.))
                    .size_full()
                    .rounded(px(19.))
                    .bg(checkerboard(p.foreground, 1.5)),
            )
            .child(capsule)
            .with_animation(
                anim_key,
                Animation::new(Duration::from_millis(160)).with_easing(ease_out_quint()),
                |d, along| d.opacity(0.86 + 0.14 * along),
            );

        Some(
            h_flex()
                .absolute()
                .bottom(px(bottom))
                .left_0()
                .right_0()
                .justify_center()
                .child(wrapped)
                .into_any_element(),
        )
    }
}
