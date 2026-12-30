// Changed for Aere Agents: new here.
//! Settings ▸ More: the pages that today's Aere Agents doesn't have, each behind a row.

use super::{Section, SettingsView, sidebar};
use crate::press::ClaimsPress as _;
use crate::reader::Says as _;
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable as _, h_flex};
use gpui_kit::{
    AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement as _, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div, px,
};

impl SettingsView {
    pub(super) fn more_page(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let row = |section: Section| {
            h_flex()
                .id(section.label())
                .debug_selector(move || format!("settings section {}", section.label()))
                .mx(px(-13.))
                .px(px(13.))
                .h(px(42.))
                .gap(px(11.))
                .items_center()
                .rounded(px(11.))
                .border_1()
                .border_color(gpui_kit::transparent_black())
                .focus_visible(|d| d.border_color(p.foreground))
                .cursor_pointer()
                .claims_press()
                .hover(|d| d.bg(p.hover))
                .says(section.label())
                .child(sidebar::tile(section, p))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(section.label()),
                )
                .child(
                    Icon::new(IconName::ChevronRight)
                        .xsmall()
                        .text_color(p.muted_foreground),
                )
                .on_click(cx.listener(move |this, _, window, cx| this.goes(section, window, cx)))
        };
        let pages = Section::all().into_iter();
        let pages = pages.filter(|it| it.parent() == Some(Section::More));
        self.boxes(p).children(pages.map(row)).into_any_element()
    }
}
