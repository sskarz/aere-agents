// Changed for Aere Agents.
//! Settings ▸ Projects: where projects go, then one row per project; a row
//! opens that project's settings.

use super::look::quiet;
use super::project_card::{self, Page};
use super::{Field, SettingsView};
use crate::press::ClaimsPress as _;
use crate::reader::Says as _;
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement as _, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, Window, div, px,
};

impl SettingsView {
    pub(super) fn projects_page(
        &mut self,
        p: &Palette,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let projects: Vec<loft_protocol::Project> = {
            let store = self.store.read(cx);
            let mut list: Vec<_> = store
                .workspace
                .projects
                .iter()
                .filter(|p| !store.is_chats(p))
                .cloned()
                .collect();
            list.sort_by_key(|p| p.name.to_lowercase());
            list
        };
        // Which folders projects come from is the desktop app's to set.
        let folders = (!crate::host::IS_WEB).then(|| {
            [
                ("New projects go in", Field::NewProjectsDir),
                ("Add project starts in", Field::ProjectsDir),
            ]
            .map(|(label, field)| self.setting_row(label, "", self.text_field(field), p))
        });
        let mut page = (self.boxes(p))
            .children(folders.into_iter().flatten())
            .part("Your projects");
        for project in &projects {
            let id = project.id.clone();
            page = page.child(
                h_flex()
                    .id(SharedString::from(format!("project-row-{id}")))
                    .debug_selector(|| format!("set up {}", project.name))
                    .gap_3()
                    .items_center()
                    .mx(px(-13.))
                    .px(px(13.))
                    .py(px(8.))
                    .rounded(px(11.))
                    .cursor_pointer()
                    .claims_press()
                    .hover(|d| d.bg(p.hover))
                    .child(crate::project_icon::badge(project, 24., p))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .truncate()
                                    .child(project.name.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .truncate()
                                    .text_color(p.muted_foreground)
                                    .child(crate::workspace::folders_of(project)),
                            ),
                    )
                    .child(
                        Icon::new(IconName::ChevronRight)
                            .small()
                            .text_color(p.muted_foreground),
                    )
                    .says(project.name.clone())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let store = this.store.clone();
                        project_card::show(store, id.clone(), Page::General, window, cx);
                    })),
            );
        }
        if projects.is_empty() {
            let words = match crate::host::IS_WEB {
                true => "No projects yet. Add one in the desktop app.".to_owned(),
                false => {
                    let keys = crate::keymap::hint("add_project", cx);
                    format!("No projects yet. Add one with {keys}.")
                }
            };
            page = page.child(quiet(words, p));
        }
        page.into_any_element()
    }
}
