// Changed for Aere Agents: new here.
//! A compact picture and steps cue on top of each page of Settings.

use super::Section;
use crate::theme::{self, Palette};
use gpui_kit::component::h_flex;
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, App, InteractiveElement as _, IntoElement,
    ParentElement as _, Styled as _, div, px, svg,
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
    let mut steps = h_flex().gap(px(3.)).items_center();
    for ix in 0..STEPS {
        let on = ix == step;
        steps = steps.child(
            div()
                .h(px(3.))
                .w(px(if on { 18. } else { 6. }))
                .rounded_full()
                .bg(if on { p.accent } else { p.border }),
        );
    }
    let strip = h_flex()
        .id("settings-page-header")
        .debug_selector(|| "settings-page-header".into())
        .h(px(32.))
        .px(px(6.))
        .gap(px(8.))
        .items_center()
        .rounded(px(9.))
        .border_1()
        .border_color(p.border)
        .bg(p.elevated)
        .child(
            div()
                .size(px(22.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .bg(p.muted)
                .child(
                    svg()
                        .path(section.drawing())
                        .size(px(14.))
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
