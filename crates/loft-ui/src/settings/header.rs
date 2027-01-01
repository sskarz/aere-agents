// Changed for Aere Agents: new here.
//! A compact picture and steps cue on top of each page of Settings.

use super::Section;
use crate::theme::{self, Palette};
use gpui_kit::component::h_flex;
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, App, InteractiveElement as _, IntoElement,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, div, px, svg,
};
use std::time::Duration;

const STEPS: usize = 4;

fn step_of(section: Section) -> usize {
    match section.parent().unwrap_or(section) {
        Section::About | Section::General | Section::Appearance | Section::Shortcuts => 0,
        Section::Agents | Section::Plugins | Section::Machines | Section::Usage | Section::Web => 1,
        Section::Threads | Section::Projects | Section::Worktrees => 2,
        _ => 3,
    }
}

pub(super) fn page_header(section: Section, p: &Palette, cx: &App) -> AnyElement {
    let step = step_of(section);
    let mut steps = h_flex().gap(px(4.)).items_center();
    for ix in 0..STEPS {
        let on = ix == step;
        steps = steps.child(
            div()
                .h(px(3.))
                .w(px(if on { 22. } else { 8. }))
                .rounded_full()
                .bg(if on { p.accent } else { p.border }),
        );
    }
    let strip = h_flex()
        .id("settings-page-header")
        .debug_selector(|| "settings-page-header".into())
        .w_full()
        .h(px(52.))
        .mb(px(14.))
        .px(px(12.))
        .gap(px(12.))
        .items_center()
        .rounded(px(12.))
        .border_1()
        .border_color(p.border)
        .bg(p.elevated)
        .child(
            div()
                .size(px(34.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(9.))
                .bg(p.muted)
                .child(
                    svg()
                        .path(section.drawing())
                        .size(px(21.))
                        .text_color(p.foreground),
                ),
        )
        .child(steps);
    if theme::reduce_motion(cx) {
        strip.into_any_element()
    } else {
        strip
            .with_animation(
                ("settings-page-header", section as usize),
                Animation::new(Duration::from_millis(180)),
                |d, along| d.opacity(along),
            )
            .into_any_element()
    }
}
