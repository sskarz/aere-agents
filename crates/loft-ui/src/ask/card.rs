// Changed for Aere Agents: new here.
//! A permission card drawn the same here or from another machine: paper, what it asks, all it would do, and its answers.

use super::sheet::{paper, points, soft_shadow};
use crate::reader::Says as _;
use crate::theme::Palette;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::v_flex;
use gpui_kit::{
    AnyElement, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _, Pixels,
    SharedString, StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _,
    px, relative,
};

pub(crate) struct Face {
    pub key: SharedString,
    pub headline: SharedString,
    pub call: Option<SharedString>,
    pub from: Option<AnyElement>,
    pub title: Option<String>,
    pub pretty: Option<String>,
    pub body: Option<String>,
    pub blocks: Vec<String>,
    pub plan: Option<String>,
    pub notes: Vec<String>,
    pub cut_note: Option<String>,
    pub is_answered: bool,
}

/// Draw the card around `answers`. `guard` is `just_came`'s for the request.
pub(crate) fn draw(
    face: Face,
    guard: impl IntoElement,
    answers: impl IntoElement,
    window: Pixels,
    p: &Palette,
) -> AnyElement {
    let quiet = |(at, words): (usize, String)| {
        div()
            .id((SharedString::from(format!("asked-{}", face.key)), at))
            .reads(words.clone())
            .text_size(points(13.5))
            .line_height(relative(1.3))
            .text_color(p.muted_foreground)
            .child(words)
    };
    let mono = |suffix: &str, words: String| {
        div()
            .id(SharedString::from(format!("asked-{}-{}", suffix, face.key)))
            .reads(words.clone())
            .min_w_0()
            .font_family(p.mono.clone())
            .text_size(points(12.))
            .line_height(relative(1.35))
            .text_color(p.muted_foreground)
            .child(words)
    };
    let headline = div()
        .id(SharedString::from(format!("asks-{}", face.key)))
        .heads(face.headline.clone(), 2)
        .text_size(points(15.))
        .line_height(relative(1.3))
        .font_weight(FontWeight::SEMIBOLD)
        .child(face.headline.clone())
        .when_some(face.call.clone(), |d, call| {
            d.tooltip(move |window, cx| Tooltip::new(call.clone()).build(window, cx))
        });
    let mut content = v_flex()
        .id(SharedString::from(format!("asks-scroll-{}", face.key)))
        .max_h(window * 0.4)
        .overflow_y_scroll()
        .gap(px(6.))
        .child(headline)
        .children(face.title.clone().map(|title| quiet((0, title))));
    for (suffix, words) in [("pretty", face.pretty.clone()), ("body", face.body.clone())] {
        if let Some(words) = words {
            content = content.child(mono(suffix, words));
        }
    }
    if let Some(plan) = face.plan.clone() {
        let view = crate::text::markdown(
            SharedString::from(format!("plan-{}", face.key)),
            plan.clone(),
        );
        let said = crate::reader::words(
            format!("plan-{}-said", face.key),
            None,
            &plan,
            std::sync::Arc::new(|url, _, cx| crate::file_links::open_outside(url, cx)),
        );
        content = content.child(
            div()
                .relative()
                .children(said)
                .child(crate::items::code_blocks(view, p)),
        );
    }
    for (at, part) in face.blocks.iter().enumerate() {
        content = content.child(
            div()
                .id((SharedString::from(format!("asked-block-{}", face.key)), at))
                .reads(crate::reader::long(part))
                .min_w_0()
                .max_w_full()
                .px(px(8.))
                .py(px(3.))
                .rounded(px(6.))
                .bg(p.muted)
                .font_family(p.mono.clone())
                .text_size(p.mono_size)
                .child(part.clone()),
        );
    }
    content = content
        .when_some(face.cut_note.clone(), |d, note| {
            d.child(quiet((usize::MAX, note)))
        })
        .children((1..).zip(face.notes.clone()).map(quiet));
    div()
        .relative()
        .child(paper(p).shadow(soft_shadow(p.dark)))
        .child(guard)
        .child(
            v_flex()
                .relative()
                .px(px(16.))
                .py(px(14.))
                .gap(px(14.))
                .when(face.is_answered, |d| d.opacity(0.6))
                .children(face.from)
                .child(content)
                .child(answers),
        )
        .into_any_element()
}
