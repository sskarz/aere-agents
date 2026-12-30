// Changed for Aere Agents.
//! Settings ▸ Projects: where projects go, then one row per project; a row
//! opens that project's settings.

use super::project_card::{self, Page};
use super::{Field, SettingsView};
use crate::press::ClaimsPress as _;
use crate::reader::Says as _;
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, Context, InteractiveElement as _, IntoElement as _, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _, px,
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
        let mut rows = v_flex()
            .rounded(px(10.))
            .border_1()
            .border_color(p.border)
            .overflow_hidden();
        for (ix, project) in projects.iter().enumerate() {
            let id = project.id.clone();
            rows = rows.child(
                h_flex()
                    .id(SharedString::from(format!("project-row-{id}")))
                    .debug_selector(|| format!("set up {}", project.name))
                    .gap_3()
                    .items_center()
                    .px_4()
                    .py_2p5()
                    .cursor_pointer()
                    .claims_press()
                    .hover(|d| d.bg(p.hover))
                    .when(ix > 0, |d| {
                        d.border_t_1().border_color(p.border.opacity(0.6))
                    })
                    .child(crate::project_icon::badge(project, 24., p))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_sm().truncate().child(project.name.clone()))
                            .child(
                                div()
                                    .text_xs()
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
            rows = rows.child(
                div()
                    .px_4()
                    .py_3()
                    .text_sm()
                    .text_color(p.muted_foreground)
                    .child(if crate::host::IS_WEB {
                        "No projects yet. Add one in the desktop app.".to_owned()
                    } else {
                        format!(
                            "No projects yet. Add one with {}.",
                            crate::keymap::display("secondary-o")
                        )
                    }),
            );
        }
        v_flex()
            // Which folders projects come from is the desktop app's to set.
            .when(!crate::host::IS_WEB, |d| {
                d.child(self.setting_row(
                    "New projects go in",
                    "",
                    self.text_field(Field::NewProjectsDir),
                    p,
                ))
                .child(self.setting_row(
                    "Add project starts in",
                    "",
                    self.text_field(Field::ProjectsDir),
                    p,
                ))
            })
            .child(
                div()
                    .pt_6()
                    .pb_2()
                    .text_sm()
                    .text_color(p.muted_foreground)
                    .child("Choose a project."),
            )
            .child(rows)
            .into_any_element()
    }
}
