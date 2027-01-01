// Changed for Aere Agents: new here.
//! A design in the artifact viewer: its canvas, where the person changes it, and Play, where one of its frames is the page it is and its links
//! lead to the others. The canvas is the engine's page (`loft-core/src/design_canvas.rs`) and saves by itself. Here is what it can't do from
//! there: what is picked goes along with the next message, comments and questions go to the chat, a frame is played.
//!
//! A document is typed in the same way, on a page of its own (`doc.js` there): it saves by itself, and words that are picked in it go along with
//! the next message. It has no tools, no Play, and the comments of every other artifact.
//!
//! Names and words that it says are an agent's: shown as text on a line.

use super::artifact::{ArtifactView, WIDTHS};
use super::present::{self, Presenter, Slides};
use crate::buttons::{self, Tip as _};
use crate::command_text::words_on_a_line;
use crate::press::ClaimsPress as _;
use crate::reader::Says as _;
use crate::store::{AppStore, request_in};
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::{Icon, Sizable as _, h_flex};
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, AnyWindowHandle, App, Context, Entity, EventEmitter,
    FontWeight, InteractiveElement as _, IntoElement as _, MouseButton, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, WeakEntity, Window, checkerboard,
    div, ease_out_quint, prelude::FluentBuilder as _, px, svg,
};
use loft_protocol::{
    ArtifactComment, ArtifactCommentId, ArtifactId, ArtifactInfo, ArtifactKind, CanvasAsk,
    CanvasMode, CanvasSaid, DesignPart, Request, Response, ThreadId,
};
use std::time::Duration;

const NAME_CHARACTERS: usize = 80;

/// What the person does on a design.
pub(super) struct Hand {
    /// The page of the frame that is played.
    pub playing: Option<String>,
    /// What is picked on the canvas.
    part: Option<DesignPart>,
    /// Active interaction mode for non-slides designs (defaults to `Interact`).
    pub mode: CanvasMode,
    /// Ordered `design.json` page tabs when the design defines 2+ pages.
    pub pages: Vec<String>,
    /// Currently active `design.json` page tab.
    pub active_page: Option<String>,
    /// Slides that are shown to a room, over this very window.
    pub presenting: Option<Entity<Presenter>>,
    /// Last observed browser page zoom percentage (`100` = `100%`) for docs.
    pub zoom_pct: u32,
    /// Last reported canvas zoom percentage (`None` until the current canvas reports one).
    pub canvas_zoom_pct: Option<u32>,
    /// The window that it was drawn in last.
    pub window: Option<AnyWindowHandle>,
}

impl Default for Hand {
    fn default() -> Self {
        Self {
            playing: None,
            part: None,
            mode: CanvasMode::default(),
            pages: Vec::new(),
            active_page: None,
            presenting: None,
            zoom_pct: 100,
            canvas_zoom_pct: None,
            window: None,
        }
    }
}

/// Converts a zoom factor (`1.0` = `100%`) to a bounded display percentage.
pub(super) fn zoom_percent(zoom: f32) -> u32 {
    if !zoom.is_finite() {
        return 100;
    }
    (zoom * 100.).round().clamp(3., 1000.) as u32
}

/// How many open comments the floating palette badge should display.
/// On design/slides canvases comments are sent immediately and removed when resolved;
/// on documents (and other artifacts) comments remain open until sent.
pub(super) fn palette_comment_count(is_design: bool, comments: &[ArtifactComment]) -> usize {
    if is_design {
        comments.len()
    } else {
        comments.iter().filter(|c| c.sent.is_none()).count()
    }
}

/// Active mode shown in the floating bottom palette (`Slides` defaults to `Edit`).
pub(super) fn effective_palette_mode(is_slides: bool, mode: CanvasMode) -> CanvasMode {
    if is_slides && mode == CanvasMode::Interact {
        CanvasMode::Edit
    } else {
        mode
    }
}

/// Bottom offset (in logical px) for the floating mode palette.
/// Lifts above the canvas JS `.tools` bar (`bottom: 18px; height: 46px`) when Edit or Comment
/// tools are shown on designs/slides so the two bars never overlap.
pub(super) fn palette_bottom_offset(is_design: bool, effective_mode: CanvasMode) -> f32 {
    if is_design && effective_mode != CanvasMode::Interact {
        72.
    } else {
        16.
    }
}

/// What a design needs of the window that it stands in.
pub(crate) enum DesignEvent {
    /// Escape was pressed, and the canvas had no use for it.
    Escaped,
    /// The person wants to write to the chat about what is picked.
    Writes,
}

impl EventEmitter<DesignEvent> for ArtifactView {}

impl ArtifactView {
    /// Slides are one, too.
    pub(super) fn is_design(&self) -> bool {
        self.kind().is_some_and(is_design)
    }

    pub(super) fn is_slides(&self) -> bool {
        self.kind() == Some(ArtifactKind::Slides)
    }

    /// The person changes it right where it is shown: a design, or a document they type in.
    pub(super) fn is_typed_in(&self) -> bool {
        self.kind().is_some_and(is_typed_in)
    }

    /// What is picked goes with the next message to the chat beside it.
    pub(crate) fn part(&self) -> Option<&DesignPart> {
        self.hand.part.as_ref().filter(|_| self.is_live())
    }

    /// The person took it out of the message.
    pub(crate) fn drop_part(&mut self, cx: &mut Context<Self>) {
        self.hand.part = None;
        self.asks_canvas(CanvasAsk::DropPick, cx);
        cx.notify();
    }

    /// The page of the frame that a picture is of. `None`: the first.
    pub(super) fn frame(&self) -> Option<String> {
        let playing = self.hand.playing.clone();
        playing.or_else(|| self.part()?.file.clone())
    }

    pub(super) fn frame_name(&self) -> Option<String> {
        let name = words_on_a_line(self.part()?.frame.as_ref()?, NAME_CHARACTERS);
        (!name.is_empty()).then_some(name)
    }

    /// Another page stands there, or none.
    pub(super) fn leaves_canvas(&mut self) {
        self.hand.part = None;
        self.hand.canvas_zoom_pct = None;
    }

    fn asks_canvas(&mut self, ask: CanvasAsk, cx: &mut Context<Self>) {
        let id = self.page().and_then(|page| page.read(cx).id().cloned());
        let Some(id) = id.filter(|_| self.is_live()) else {
            return;
        };
        let store = self.store.clone();
        let request = Request::ArtifactCanvas { id, ask };
        // (A canvas that said nothing yet isn't there yet.)
        request_in(&store, request, cx, |_, _, _| {});
    }

    /// The canvas may have been open before, with something picked or its comment tool in hand.
    pub(super) fn finds_out(&mut self, cx: &mut Context<Self>) {
        let Some(page) = self.page().filter(|_| self.is_live()).cloned() else {
            return;
        };
        let Some(id) = page.read(cx).id().cloned() else {
            return;
        };
        let store = self.store.clone();
        let ask = CanvasAsk::Say;
        let request = Request::ArtifactCanvas { id, ask };
        request_in(&store, request, cx, move |this, answer, cx| {
            let Ok(Response::CanvasSaid { said }) = answer else {
                return;
            };
            if this.is_live() && this.page() == Some(&page) {
                for said in said {
                    this.hears(said, cx);
                }
            }
        });
    }

    pub(super) fn set_mode(
        &mut self,
        mode: CanvasMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.hand.playing.is_some() {
            self.hand.mode = mode;
            self.stops_playing(cx);
            return;
        }
        self.hand.mode = mode;
        self.asks_canvas(CanvasAsk::Mode { mode }, cx);
        if let Some(page) = self.page() {
            window.focus(&gpui_kit::Focusable::focus_handle(page.read(cx), cx), cx);
        }
        cx.notify();
    }

    pub(super) fn select_page(&mut self, page: String, cx: &mut Context<Self>) {
        if !self.hand.pages.contains(&page) || self.hand.active_page.as_deref() == Some(&page) {
            return;
        }
        self.hand.active_page = Some(page.clone());
        self.asks_canvas(CanvasAsk::Page { page }, cx);
        cx.notify();
    }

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

    /// Horizontal tab bar for multi-page `design.json` canvases (`pages.len() >= 2`).
    pub(super) fn page_tabs(&self, p: &Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.is_design() || self.is_slides() || self.hand.pages.len() < 2 {
            return None;
        }
        let active = self
            .hand
            .active_page
            .as_deref()
            .or_else(|| self.hand.pages.first().map(String::as_str));
        let bar = h_flex()
            .id("design-page-tabs")
            .flex_none()
            .w_full()
            .h(px(34.))
            .px(px(12.))
            .gap(px(4.))
            .items_center()
            .border_b_1()
            .border_color(p.border)
            .bg(p.background)
            .overflow_x_scroll()
            .children(self.hand.pages.iter().enumerate().map(|(ix, page_name)| {
                let is_active = active == Some(page_name.as_str());
                let name = page_name.clone();
                let display = words_on_a_line(page_name, NAME_CHARACTERS);
                let tab = div()
                    .id(SharedString::from(format!("design-page-tab-{ix}")))
                    .flex_none()
                    .px(px(10.))
                    .py(px(4.))
                    .rounded(px(7.))
                    .cursor_pointer()
                    .text_size(px(12.))
                    .font_weight(if is_active {
                        gpui_kit::FontWeight::SEMIBOLD
                    } else {
                        gpui_kit::FontWeight::MEDIUM
                    })
                    .text_color(if is_active {
                        p.foreground
                    } else {
                        p.muted_foreground
                    })
                    .when(is_active, |d| d.bg(p.selected))
                    .when(!is_active, |d| {
                        d.hover(|d| d.bg(p.hover).text_color(p.foreground))
                    })
                    .says(format!("Show page {display}"))
                    .picked(is_active)
                    .child(display)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select_page(name.clone(), cx);
                    }));
                #[cfg(all(test, feature = "test-support"))]
                let tab = tab.debug_selector({
                    let name = page_name.clone();
                    move || format!("design page {name}")
                });
                tab
            }));
        Some(bar.into_any_element())
    }

    pub(super) fn hears(&mut self, said: CanvasSaid, cx: &mut Context<Self>) {
        match said {
            CanvasSaid::Picked { part } => self.hand.part = part,
            CanvasSaid::Tool { is_comment } => {
                if is_comment {
                    self.hand.mode = CanvasMode::Comment;
                } else if self.hand.mode == CanvasMode::Comment {
                    self.hand.mode = if self.is_slides() {
                        CanvasMode::Edit
                    } else {
                        CanvasMode::Interact
                    };
                }
            }
            CanvasSaid::Mode { mode } => {
                self.hand.mode = mode;
            }
            CanvasSaid::Page { page, pages } => {
                if pages.len() >= 2 {
                    self.hand.pages = pages;
                    self.hand.active_page = page
                        .filter(|p| self.hand.pages.contains(p))
                        .or_else(|| {
                            self.hand
                                .active_page
                                .take()
                                .filter(|p| self.hand.pages.contains(p))
                        })
                        .or_else(|| self.hand.pages.first().cloned());
                } else {
                    self.hand.pages.clear();
                    self.hand.active_page = None;
                }
            }
            CanvasSaid::Zoom { zoom } => {
                self.hand.canvas_zoom_pct = Some(zoom_percent(zoom));
            }
            CanvasSaid::Escape => cx.emit(DesignEvent::Escaped),
            CanvasSaid::Play { file, .. } if self.is_slides() => self.presents(Some(file), cx),
            CanvasSaid::Play { file, width } => self.plays(file, width, cx),
            CanvasSaid::Plays { file } => {
                if self.hand.playing.is_some() {
                    self.hand.playing = Some(file);
                }
            }
            CanvasSaid::Ask {
                part,
                text: Some(text),
            } => self.asks_chat(text, part, cx),
            CanvasSaid::Ask { part, text: None } => {
                self.hand.part = part;
                cx.emit(DesignEvent::Writes);
            }
            CanvasSaid::Comment { anchor, text } => self.comments_on(anchor, text, cx),
            CanvasSaid::ResolveComment { id } => {
                let request = Request::RemoveArtifactComments {
                    artifact_id: self.id.clone(),
                    comment_ids: vec![id],
                };
                self.change(request, cx, |_, _, _| {});
            }
            CanvasSaid::SendComment { id } => self.sends_comment(id, cx),
            CanvasSaid::Problem { text } => self.fails(text, cx),
        }
        cx.notify();
    }

    /// The chat that made it.
    pub(crate) fn made_in(&self) -> Option<(ThreadId, ArtifactId)> {
        let artifact = self.artifact.as_ref()?;
        Some((artifact.thread_id.clone(), artifact.id.clone()))
    }

    /// The chat that the design stands beside, if it may use it. `None`: the one that made it.
    fn chat_beside(&self, cx: &App) -> Option<ThreadId> {
        let artifact = self.artifact.as_ref()?;
        let store = self.store.read(cx);
        let beside = store.selected.as_ref().filter(|_| !store.has_page())?;
        let is_its = store.workspace.thread(beside)?.project_id == artifact.project_id;
        let may = *beside == artifact.thread_id || is_in_project(&self.store, artifact, cx);
        (is_its && may).then(|| beside.clone())
    }

    /// The person's words, sent from the design to its chat.
    fn asks_chat(&mut self, text: String, part: Option<DesignPart>, cx: &mut Context<Self>) {
        let request = Request::AskAboutArtifact {
            artifact_id: self.id.clone(),
            text: with_part(text, part.as_ref()),
            to: self.chat_beside(cx),
        };
        let store = self.store.clone();
        request_in(&store, request, cx, |this, answer, cx| {
            if let Err(err) = answer {
                this.fails(err.message, cx);
            }
        });
    }

    /// A comment on a design goes at once, and its answer comes back to it.
    fn comments_on(&mut self, anchor: serde_json::Value, text: String, cx: &mut Context<Self>) {
        let Some(version) = self.version() else {
            return;
        };
        let had: Vec<_> = self.comments.all.iter().map(|had| had.id.clone()).collect();
        let request = Request::AddArtifactComment {
            artifact_id: self.id.clone(),
            version,
            anchor,
            body: text.clone(),
        };
        self.change(request, cx, move |this, answer, cx| {
            let Response::Artifact { comments, .. } = answer else {
                return;
            };
            // (Several may come at once.)
            let is_new = |new: &&ArtifactComment| !had.contains(&new.id) && new.body == text;
            let new = comments.iter().rfind(is_new);
            if let Some(new) = new {
                this.sends_comment(new.id.clone(), cx);
            }
        });
    }

    fn sends_comment(&mut self, id: ArtifactCommentId, cx: &mut Context<Self>) {
        let request = Request::SendArtifactComments {
            artifact_id: self.id.clone(),
            comment_ids: vec![id],
            to: self.chat_beside(cx),
        };
        self.change(request, cx, |_, _, _| {});
    }

    // -- Play ---------------------------------------------------------------------

    pub(super) fn play_button(&self, cx: &mut Context<Self>) -> Button {
        let is_playing = self.hand.playing.is_some();
        let (icon, words) = match is_playing {
            false if self.is_slides() => (IconName::Play, "Present"),
            false => (IconName::Play, "Play"),
            true => (IconName::Frame, "Back to the design"),
        };
        let button = buttons::glyph("artifact-play");
        #[cfg(all(test, feature = "test-support"))]
        let button = button.debug_selector(|| "play".into());
        (button.icon(icon).tip(words)).on_click(cx.listener(|this, _, _, cx| this.play_pressed(cx)))
    }

    fn play_pressed(&mut self, cx: &mut Context<Self>) {
        if self.hand.playing.is_some() {
            self.stops_playing(cx);
            return;
        }
        // What was changed a moment ago is saved first, and it is the frame that is picked.
        if self.is_live() {
            return self.asks_canvas(CanvasAsk::Play, cx);
        }
        if self.is_slides() {
            // From the one that its canvas is at.
            let Some(id) = self.page().and_then(|page| page.read(cx).id().cloned()) else {
                return self.presents(None, cx);
            };
            let ask = CanvasAsk::Play;
            let (store, request) = (self.store.clone(), Request::ArtifactCanvas { id, ask });
            request_in(&store, request, cx, |this, answer, cx| {
                let at = match answer {
                    Ok(Response::CanvasSaid { said }) => said.into_iter().find_map(|it| match it {
                        CanvasSaid::Play { file, .. } => Some(file),
                        _ => None,
                    }),
                    _ => None,
                };
                this.presents(at, cx);
            });
            return;
        }
        let Some(version) = self.version() else {
            return;
        };
        let request = Request::DesignFrames {
            artifact_id: self.id.clone(),
            version,
        };
        let store = self.store.clone();
        request_in(&store, request, cx, move |this, answer, cx| match answer {
            Ok(Response::DesignFrames { frames }) => {
                if this.version() != Some(version) || this.is_live() {
                    return;
                }
                match frames.into_iter().next() {
                    Some(first) => this.plays(first.file, first.width, cx),
                    None => this.says("This design has no frames yet.".into(), cx),
                }
            }
            Ok(_) => {}
            Err(err) => this.fails(err.message, cx),
        });
    }

    /// The slides of the version on the screen on the whole screen, from `at`. `None`: from the first.
    fn presents(&mut self, at: Option<String>, cx: &mut Context<Self>) {
        // (What the person did a moment ago may have made a new version.)
        let artifact_id = self.id.clone();
        self.change(
            Request::ReadArtifact { artifact_id },
            cx,
            |_, answer, cx| {
                let Response::Artifact { artifact, .. } = answer else {
                    return;
                };
                let latest = artifact.version;
                // (The answer is taken in first.)
                let me = cx.entity().downgrade();
                cx.defer(move |cx| {
                    _ = me.update(cx, |this, cx| this.presents_version(latest, at, cx));
                });
            },
        );
    }

    fn presents_version(&mut self, latest: u32, at: Option<String>, cx: &mut Context<Self>) {
        let version = match self.is_live() {
            true => Some(latest),
            false => self.version(),
        };
        let (Some(version), Some(window)) = (version, self.hand.window) else {
            return;
        };
        let request = Request::DesignFrames {
            artifact_id: self.id.clone(),
            version,
        };
        let store = self.store.clone();
        request_in(&store, request, cx, move |this, answer, cx| match answer {
            Ok(Response::DesignFrames { frames }) => {
                let files: Vec<_> = frames.into_iter().map(|frame| frame.file).collect();
                let Some(first) = files.first() else {
                    return this.says("There are no slides yet.".into(), cx);
                };
                let slides = Slides {
                    artifact: this.id.clone(),
                    version,
                    at: at.filter(|at| files.contains(at)).unwrap_or(first.clone()),
                    files,
                };
                let me = cx.entity().downgrade();
                cx.defer(move |cx| {
                    _ = window.update(cx, |_, window, cx| begins(&me, slides, window, cx));
                });
            }
            Ok(_) => {}
            Err(err) => this.fails(err.message, cx),
        });
    }

    /// Back from the slides, at the one they ended on.
    fn is_back(&mut self, file: String, cx: &mut Context<Self>) {
        // (The canvas of an earlier version, too.)
        if let Some(id) = self.page().and_then(|page| page.read(cx).id().cloned()) {
            let ask = CanvasAsk::Slide { file };
            let (store, request) = (self.store.clone(), Request::ArtifactCanvas { id, ask });
            request_in(&store, request, cx, |_, _, _| {});
        }
        let (page, window) = (self.page().cloned(), self.hand.window);
        if let (Some(page), Some(window)) = (page, window) {
            cx.defer(move |cx| {
                _ = window.update(cx, |_, window, cx| {
                    window.focus(&gpui_kit::Focusable::focus_handle(page.read(cx), cx), cx);
                });
            });
        }
    }

    /// The frame is laid out as the narrowest of the widths that has room for it.
    fn plays(&mut self, file: String, width: u32, cx: &mut Context<Self>) {
        if self.hand.playing.is_some() {
            return;
        }
        self.leaves_canvas();
        self.hand.playing = Some(file);
        let fits = WIDTHS.iter().rev().find(|(_, there)| width <= *there);
        self.set_width(fits.map(|(_, width)| *width), cx);
    }

    /// Whether something was played.
    pub(crate) fn stops_playing(&mut self, cx: &mut Context<Self>) -> bool {
        let was_playing = self.hand.playing.take().is_some();
        if was_playing {
            // (The page that is played stays as it is until the canvas is there.)
            self.width = None;
            cx.notify();
        }
        was_playing
    }
}

/// What the canvas is for.
fn is_design(kind: ArtifactKind) -> bool {
    matches!(kind, ArtifactKind::Design | ArtifactKind::Slides)
}

/// The person changes it right where it is shown.
pub(super) fn is_typed_in(kind: ArtifactKind) -> bool {
    is_design(kind) || kind == ArtifactKind::Doc
}

fn begins(view: &WeakEntity<ArtifactView>, slides: Slides, window: &mut Window, cx: &mut App) {
    let Some(there) = view.upgrade() else {
        return;
    };
    // (Pressed twice.)
    if present::is_showing(&slides.artifact, cx) {
        return;
    }
    let (store, back) = (there.read(cx).store.clone(), view.clone());
    let done = move |file, cx: &mut App| {
        _ = back.update(cx, |view, cx| view.is_back(file, cx));
    };
    let over = present::start(store, slides, done, window, cx);
    there.update(cx, |view, cx| {
        if let Some(over) = &over {
            let ended = cx.subscribe(over, |view, _, _: &present::Ended, cx| {
                view.hand.presenting = None;
                cx.notify();
            });
            ended.detach();
        }
        view.hand.presenting = over;
        cx.notify();
    });
}

/// An agent reads what the person means after their words.
pub(crate) fn with_part(text: String, part: Option<&DesignPart>) -> String {
    match part {
        Some(part) if text.is_empty() => part.line.clone(),
        // (A message that was taken back has it already.)
        Some(part) if text.ends_with(&part.line) => text,
        Some(part) => format!("{text}\n\n{}", part.line),
        None => text,
    }
}

/// What is picked, in the message box.
pub(crate) fn chip(view: Entity<ArtifactView>, part: &DesignPart, p: &Palette) -> AnyElement {
    let name = SharedString::from(words_on_a_line(&part.name, NAME_CHARACTERS));
    // (Words of a document are in no frame.)
    let icon = match part.frame.is_none() && part.file.is_some() {
        true => IconName::FileText,
        false => IconName::Frame,
    };
    let row = h_flex().id("picked-part");
    let drop = div().id("drop-part");
    #[cfg(all(test, feature = "test-support"))]
    let (row, drop) = (
        row.debug_selector(|| "picked part".into()),
        drop.debug_selector(|| "drop part".into()),
    );
    row.gap_1p5()
        .items_center()
        .max_w(px(300.))
        .px_1p5()
        .py(px(3.))
        .rounded(px(8.))
        .border_1()
        .border_color(p.accent.opacity(0.35))
        .bg(p.accent.opacity(0.08))
        .text_xs()
        .holds(name.clone())
        .child(Icon::new(icon).xsmall().text_color(p.accent))
        .child(div().min_w_0().truncate().child(name.clone()))
        .child(
            drop.flex_none()
                .cursor_pointer()
                .p(px(2.))
                .rounded(px(5.))
                .text_color(p.muted_foreground)
                .hover(|d| d.bg(p.selected).text_color(p.foreground))
                .says(format!("Leave out {name}"))
                .child(Icon::new(IconName::X).xsmall())
                .claims_press()
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    view.update(cx, |view, cx| view.drop_part(cx));
                }),
        )
        .into_any_element()
}

/// It isn't of a chat outside projects.
fn is_in_project(store: &Entity<AppStore>, of: &ArtifactInfo, cx: &App) -> bool {
    let store = store.read(cx);
    let mut projects = store.workspace.projects.iter();
    let project = projects.find(|project| project.id == of.project_id);
    project.is_some_and(|project| !store.is_chats(project))
}
