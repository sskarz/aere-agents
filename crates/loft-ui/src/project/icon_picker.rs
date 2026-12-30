// Changed for Aere Agents: new here.
//! What a project's icon is picked from: twelve small drawings in the chosen ink, the six inks, or a picture of the person's own.

use crate::press::ClaimsPress as _;
use crate::project_icon::{dot, picked, stamp};
use crate::reader::Says as _;
use crate::theme::Palette;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, InteractiveElement as _, IntoElement as _, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, Window, div, prelude::FluentBuilder as _, px,
};
use loft_protocol::{NewIcon, Stamp, StampInk, StampShape};
use std::rc::Rc;

pub(crate) type Pick = Rc<dyn Fn(NewIcon, &mut Window, &mut App)>;

const CELL: f32 = 40.;
const GAP: f32 = 10.;
const DOT: f32 = 26.;
const PAD: f32 = 14.;
const ACROSS: usize = 6;

/// `now` is the project's stamp, which it keeps also while it has a picture.
pub(crate) fn picker(now: Stamp, has_picture: bool, pick: Pick, p: &Palette) -> AnyElement {
    let shapes = StampShape::ALL.chunks(ACROSS).map(|shapes| {
        h_flex().gap(px(GAP)).children(shapes.iter().map(|shape| {
            let one = Stamp {
                shape: *shape,
                ink: now.ink,
            };
            let is_picked = !has_picture && now.shape == *shape;
            choice(shape.id(), shape.label(), CELL, is_picked, one, &pick, p).child(stamp(
                one,
                CELL - 6.,
                p,
            ))
        }))
    });
    let inks = StampInk::ALL.map(|ink| {
        let one = Stamp {
            shape: now.shape,
            ink,
        };
        let is_picked = !has_picture && now.ink == ink;
        choice(ink.id(), ink.label(), DOT, is_picked, one, &pick, p).child(dot(ink, DOT - 8., p))
    });
    let picker = v_flex()
        .id("icon-picker")
        .p(px(PAD))
        .w(px(2. * PAD + ACROSS as f32 * (CELL + GAP) - GAP))
        .child(v_flex().gap(px(GAP)).children(shapes))
        .child(h_flex().mt(px(14.)).gap(px(8.)).children(inks));
    with_picture(picker, pick, p).into_any_element()
}

fn choice(
    id: &'static str,
    label: &'static str,
    size: f32,
    is_picked: bool,
    one: Stamp,
    pick: &Pick,
    p: &Palette,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let pick = pick.clone();
    let choice = div().id(id);
    #[cfg(all(test, feature = "test-support"))]
    let choice = choice.debug_selector(|| format!("pick {label}"));
    choice
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(size))
        .cursor_pointer()
        .says(label)
        .aria_selected(is_picked)
        .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
        .when(is_picked, |d| d.child(picked(size, p)))
        .claims_press()
        .on_click(move |_, window, cx| pick(NewIcon::Stamp { stamp: one }, window, cx))
}

/// Picking a file takes this computer's panel, and reading it this computer's disk: not in a browser.
#[cfg(target_arch = "wasm32")]
fn with_picture(
    picker: gpui_kit::Stateful<gpui_kit::Div>,
    _: Pick,
    _: &Palette,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    picker
}

#[cfg(not(target_arch = "wasm32"))]
fn with_picture(
    picker: gpui_kit::Stateful<gpui_kit::Div>,
    pick: Pick,
    p: &Palette,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let dropped = pick.clone();
    let red = p.red;
    let browse = div()
        .id("use-a-picture")
        .h(px(22.))
        .text_size(px(12.5))
        .text_color(p.foreground)
        .cursor_pointer()
        .hover(move |d| d.text_color(red))
        .says("Use a picture")
        .child("Use a picture…")
        .claims_press()
        .on_click(move |_, window, cx| {
            // The panel stands over the window: what it was opened from goes first.
            window.dispatch_action(Box::new(gpui_kit::base::actions::Cancel), cx);
            let chosen = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: None,
            });
            let pick = pick.clone();
            window
                .spawn(cx, async move |cx| {
                    let paths = crate::folder_picker::chosen(chosen, cx).await;
                    if let Some(path) = paths.unwrap_or_default().into_iter().next() {
                        _ = cx.update(|window, cx| take(path, pick, window, cx));
                    }
                })
                .detach();
        });
    let accent = p.accent_soft;
    picker
        .child(div().h(px(1.)).mt(px(12.)).mb(px(10.)).bg(p.border))
        .child(browse)
        .drag_over::<gpui_kit::ExternalPaths>(move |d, _, _, _| d.bg(accent))
        .on_drop(move |paths: &gpui_kit::ExternalPaths, window, cx| {
            cx.stop_propagation();
            if let Some(path) = paths.paths().first() {
                take(path.clone(), dropped.clone(), window, cx);
            }
        })
}

#[cfg(not(target_arch = "wasm32"))]
fn take(path: std::path::PathBuf, pick: Pick, window: &mut Window, cx: &mut App) {
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::component::notification::Notification;
    let made = (cx.background_executor()).spawn(crate::project_icon::from_file(path));
    window
        .spawn(cx, async move |cx| {
            let made = made.await;
            _ = cx.update(|window, cx| match made {
                Ok(icon) => pick(icon, window, cx),
                Err(err) => {
                    tracing::warn!("a picture isn't taken for an icon: {err:#}");
                    let words = "That picture can't be used.";
                    crate::reader::notes(words);
                    window.push_notification(Notification::error(words), cx);
                }
            });
        })
        .detach();
}
