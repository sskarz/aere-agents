// Changed for Aere Agents: new here.
//! The small tag that says what pays for a model: on the model in the
//! message box, and over the models in a list. Told apart by shape as well
//! as words: a key is filled and has a key on it, a balance has a dashed
//! line, what is free has none.

use crate::theme::Palette;
use gpui_kit::component::h_flex;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, div,
    prelude::FluentBuilder as _, px, svg,
};
use loft_protocol::{ModelInfo, Pay, PayKind};
use std::collections::HashMap;
use std::time::Duration;

/// Not one of Lucide's: a ring, its stem and one tooth.
pub(crate) const KEY: &str = "pay/key.svg";

const COMES_IN: Duration = Duration::from_millis(180);

/// The tag, whole at any width. Another one fades in, as it isn't there at
/// once: `place` is where it stands.
pub(crate) fn tag(place: &str, pay: &Pay, p: &Palette) -> AnyElement {
    let ink = p.foreground;
    let words = match pay.kind {
        PayKind::Key => p.elevated,
        PayKind::Free => p.muted_foreground,
        _ => ink,
    };
    let id = SharedString::from(format!("pay-{place}-{:?}-{}", pay.kind, pay.name));
    let tag = h_flex()
        .flex_none()
        .h(px(18.))
        .gap(px(3.))
        .items_center()
        .rounded(px(7.))
        .text_size(px(WORDS))
        .line_height(px(14.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(words)
        .when(!pay.is_free(), |d| d.px(px(6.)))
        .map(|d| match pay.kind {
            PayKind::Key => d
                .bg(ink)
                .child(svg().path(KEY).size(px(11.)).flex_none().text_color(words)),
            PayKind::Free => d,
            PayKind::Balance => d.border(px(1.3)).border_color(ink).border_dashed(),
            PayKind::Plan | PayKind::Other => d.border(px(1.3)).border_color(ink),
        })
        .child(div().whitespace_nowrap().child(pay.name.clone()));
    #[cfg(all(test, feature = "test-support"))]
    let tag = {
        let name = format!("{place} pays {}", pay.name);
        tag.debug_selector(|| name)
    };
    tag.with_animation(id, Animation::new(COMES_IN), |d, along| d.opacity(along))
        .into_any_element()
}

/// How wide the tag is, with words as wide as `words` (at [`WORDS`]).
pub(crate) fn width(pay: &Pay, words: f32) -> f32 {
    let around = match pay.kind {
        PayKind::Free => 0.,
        PayKind::Key => 2. * 6. + 11. + 3.,
        _ => 2. * (6. + 1.3),
    };
    (words + around).ceil() + 1.
}

/// How big its words are.
pub(crate) const WORDS: f32 = 11.;

/// What a model is, whom it comes from and what pays for it, for a tooltip.
pub(crate) fn tip(model: &str, pay: Option<&Pay>) -> SharedString {
    let lines = std::iter::once(model.to_owned()).chain(pay.into_iter().flat_map(Pay::lines));
    lines.collect::<Vec<_>>().join("\n").into()
}

/// A list of models under whom they come from.
pub(crate) struct Groups<'a> {
    models: &'a [ModelInfo],
    /// What pays for those of each group.
    over: HashMap<&'a str, Option<&'a Pay>>,
    /// What pays for all of them, where they come from one.
    pub all: Option<&'a Pay>,
}

impl<'a> Groups<'a> {
    /// Of `models` as [`ModelInfo::grouped`] puts them.
    pub fn of(models: &'a [ModelInfo]) -> Self {
        let is_grouped = models.iter().any(|m| m.group.is_some());
        let all = Pay::shared(models.iter().map(|m| m.pay.as_ref())).filter(|_| !is_grouped);
        let mut groups: HashMap<&str, Vec<Option<&Pay>>> = HashMap::new();
        for model in models {
            if let Some(group) = model.group.as_deref() {
                groups.entry(group).or_default().push(model.pay.as_ref());
            }
        }
        let over = groups
            .into_iter()
            .map(|(group, pays)| (group, Pay::shared(pays)));
        Self {
            models,
            over: over.collect(),
            all,
        }
    }

    pub fn over(&self, group: Option<&str>) -> Option<&'a Pay> {
        match group {
            None => self.all,
            Some(group) => self.over.get(group).copied().flatten(),
        }
    }

    /// The heading that stands over the model at `ix`, if a group begins.
    pub fn heading(&self, ix: usize, p: &Palette) -> Option<AnyElement> {
        let group = self.models[ix].group.as_deref()?;
        let before = ix.checked_sub(1).map(|ix| self.models[ix].group.as_deref());
        if before == Some(Some(group)) {
            return None;
        }
        Some(group_heading(group, self.over(Some(group)), ix > 0, p))
    }

    /// What pays for the model at `ix`, where that isn't what stands over it.
    pub fn own(&self, ix: usize) -> Option<&'a Pay> {
        let model = &self.models[ix];
        let pay = model.pay.as_ref()?;
        (self.over(model.group.as_deref()) != Some(pay)).then_some(pay)
    }
}

/// Whom the models under it come from, and what pays for them.
pub(crate) fn group_heading(
    group: &str,
    pay: Option<&Pay>,
    has_line: bool,
    p: &Palette,
) -> AnyElement {
    let name = SharedString::from(group.to_owned());
    let row = h_flex()
        .id(SharedString::from(format!("models-of-{group}")))
        .h(px(28.))
        .gap_2()
        .items_center()
        .px_2()
        .text_xs()
        .child(
            div()
                .min_w(px(40.))
                .truncate()
                .font_weight(FontWeight::SEMIBOLD)
                .child(name),
        )
        .children(pay.map(|pay| tag(group, pay, p)))
        .child(div().flex_1())
        .children(pay.and_then(|pay| pay.source.clone()).map(|source| {
            div()
                .flex_none()
                .text_color(p.muted_foreground)
                .child(source)
        }))
        .when_some(pay, |d, pay| {
            let tip = tip(group, Some(pay));
            d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        });
    #[cfg(all(test, feature = "test-support"))]
    let row = {
        let name = format!("models of {group}");
        row.debug_selector(|| name)
    };
    div()
        .when(has_line, |d| d.mt(px(OVER)).pt(px(OVER)).border_t_1())
        .border_color(p.border)
        .child(row)
        .into_any_element()
}

/// Over and under the line that keeps a heading from the models before it.
const OVER: f32 = 4.;

/// How high a heading is, with that line or without.
pub(crate) fn heading_high(has_line: bool) -> f32 {
    28. + if has_line { 2. * OVER + 1. } else { 0. }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_says_what_its_heading_does_not() {
        let model = |id: &str, group: Option<&str>, pay: Option<Pay>| ModelInfo {
            id: id.into(),
            display_name: id.into(),
            group: group.map(str::to_owned),
            pay,
            ..Default::default()
        };
        let (free, balance) = (Pay::free(), Pay::balance("Balance"));
        let own = Some("OpenCode");
        let models = [
            model("a", own, Some(free.clone())),
            model("b", own, Some(balance.clone())),
            model("c", Some("Other"), None),
        ];
        let groups = Groups::of(&models);
        assert_eq!(groups.all, None);
        assert_eq!(groups.over(own), Some(&balance));
        let each: Vec<_> = (0..3).map(|ix| groups.own(ix)).collect();
        assert_eq!(each, [Some(&free), None, None]);

        let plan = Pay::plan("max");
        let models = [model("a", None, plan.clone()), model("b", None, plan)];
        let groups = Groups::of(&models);
        assert_eq!(groups.all.map(|pay| &*pay.name), Some("Max plan"));
        assert_eq!(groups.own(0), None);
    }

    #[test]
    fn all_of_it_is_in_the_tooltip() {
        let pay = Pay::api_key().from_shell("ANTHROPIC_API_KEY");
        let all = "Anthropic\nAPI key\nFrom your shell (ANTHROPIC_API_KEY)";
        assert_eq!(tip("Anthropic", Some(&pay)), all);
        assert_eq!(tip("Opus", None), "Opus");
    }
}
