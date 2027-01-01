// Changed for Aere Agents: new here.
//! The card that asks the person for a permission, drawn the same whether its request came from this computer or another one:
//! paper with a soft shadow, what it asks at the top, every part of what it would do, and the answers under it.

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

/// What a card says, before its answers are put under it. Everything that comes from an agent or another machine is bounded
/// before it gets here.
pub(crate) struct Face {
    /// Names the card's own elements; unique among what stands beside it.
    pub key: SharedString,
    pub headline: SharedString,
    /// What the pointer says about the call itself, where the headline puts it in our words.
    pub call: Option<SharedString>,
    /// Whose request it is, on another machine: its logo and its agent's name.
    pub from: Option<AnyElement>,
    pub title: Option<String>,
    pub pretty: Option<String>,
    pub body: Option<String>,
    /// What it would do, part for part, on another machine.
    pub blocks: Vec<String>,
    pub plan: Option<String>,
    pub notes: Vec<String>,
    /// Said instead of nothing when not all of it could be shown, so no yes is offered there.
    pub cut_note: Option<String>,
    /// It was answered, and the machine hasn't said what came of it yet.
    pub is_answered: bool,
}

/// Draw the card around `answers`. `guard` is `just_came`'s for the request.
pub(crate) fn draw(
    face: Face,
    guard: AnyElement,
    answers: AnyElement,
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
        .children(face.title.clone().map(|title| quiet((0, title))))
        .when_some(face.pretty.clone(), |d, formatted| {
            d.child(
                div()
                    .id(SharedString::from(format!("asked-pretty-{}", face.key)))
                    .reads(formatted.clone())
                    .min_w_0()
                    .font_family(p.mono.clone())
                    .text_size(points(12.))
                    .line_height(relative(1.35))
                    .text_color(p.muted_foreground)
                    .child(formatted),
            )
        })
        .when_some(face.body.clone(), |d, body| {
            d.child(
                div()
                    .id(SharedString::from(format!("asked-body-{}", face.key)))
                    .reads(body.clone())
                    .min_w_0()
                    .font_family(p.mono.clone())
                    .text_size(points(12.))
                    .line_height(relative(1.35))
                    .text_color(p.muted_foreground)
                    .child(body),
            )
        });
    if let Some(plan) = face.plan.clone() {
        let view = crate::text::markdown(
            SharedString::from(format!("plan-{}", face.key)),
            plan.clone(),
        );
        let said = crate::reader::words(
            "plan there, said",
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
            d.child(
                div()
                    .id(SharedString::from(format!("asked-cut-{}", face.key)))
                    .reads(note.clone())
                    .text_size(points(13.5))
                    .line_height(relative(1.3))
                    .text_color(p.muted_foreground)
                    .child(note),
            )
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
