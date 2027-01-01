// Changed for Aere Agents: new here.
//! `a10` live tasks pill and right-side task drawer in a thread panel.

use super::tasks::TaskState;
use crate::buttons::{self, Tip as _};
use crate::press::ClaimsPress as _;
use crate::reader::Says as _;
use crate::theme::Palette;
use crate::workspace::WorkspaceView;
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, h_flex, v_flex};
use gpui_kit::{
    AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement as _, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _, px,
};
use loft_protocol::ThreadId;

impl WorkspaceView {
    /// `a10` live tasks pill: current task or all complete, plus done/total count.
    pub(crate) fn tasks_pill(
        &self,
        id: &ThreadId,
        tasks: &crate::project::tasks::Tasks,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let done = tasks.is_done();
        let label = tasks.label();
        let count = tasks.count();
        let id = id.clone();
        let pill = h_flex()
            .id("thread-tasks-pill")
            .flex_none()
            .h(px(34.))
            .px(px(8.))
            .gap(px(6.))
            .items_center()
            .rounded_full()
            .border_1()
            .border_color(if done { p.success } else { p.foreground })
            .bg(p.background)
            .cursor_pointer()
            .hover(|d| d.bg(p.hover))
            .says(tasks.accessible())
            .claims_press()
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_tasks(id.clone(), cx)))
            .child(
                Icon::new(IconName::ListChecks)
                    .size(px(15.))
                    .flex_none()
                    .text_color(if done { p.success } else { p.foreground }),
            )
            .child(
                div()
                    .min_w_0()
                    .max_w(px(96.))
                    .truncate()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.foreground)
                    .child(label),
            )
            .child(
                div()
                    .flex_none()
                    .font_family(p.mono.clone())
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if done { p.success } else { p.muted_foreground })
                    .child(count),
            );
        #[cfg(all(test, feature = "test-support"))]
        let pill = pill.debug_selector(|| "tasks pill".into());
        Some(pill.into_any_element())
    }

    pub(crate) fn toggle_tasks(&mut self, id: ThreadId, cx: &mut Context<Self>) {
        if self.beside.tasks_open.as_ref() == Some(&id) {
            self.beside.tasks_open = None;
        } else {
            self.beside.tasks_open = Some(id);
        }
        cx.notify();
    }

    /// Right-side timeline drawer listing the agent's own tasks.
    pub(crate) fn tasks_drawer(
        &self,
        tasks: &crate::project::tasks::Tasks,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let close = buttons::glyph("close-tasks")
            .size(px(28.))
            .p_0()
            .flex_none()
            .tip("Close tasks")
            .child(
                Icon::new(IconName::X)
                    .size(px(15.))
                    .text_color(p.foreground),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.beside.tasks_open = None;
                cx.notify();
            }));
        #[cfg(all(test, feature = "test-support"))]
        let close = close.debug_selector(|| "close tasks".into());
        let total = tasks.items.len();
        let rows = tasks.items.iter().enumerate().map(|(ix, task)| {
            let (node_color, text_color) = match task.state {
                TaskState::Done => (p.accent, p.muted_foreground),
                TaskState::Now => (p.red, p.foreground),
                TaskState::Todo => (p.border, p.muted_foreground),
            };
            let node = div()
                .flex_none()
                .size(px(20.))
                .rounded_full()
                .border_1()
                .border_color(node_color)
                .bg(match task.state {
                    TaskState::Done => p.accent_soft,
                    TaskState::Now => p.danger_soft,
                    TaskState::Todo => p.background,
                })
                .flex()
                .items_center()
                .justify_center()
                .when(task.state == TaskState::Done, |d| {
                    d.child(
                        Icon::new(IconName::Check)
                            .size(px(12.))
                            .text_color(p.accent),
                    )
                })
                .when(task.state == TaskState::Now, |d| {
                    d.child(div().size(px(7.)).rounded_full().bg(p.red))
                });
            let stem =
                (ix + 1 < total).then(|| {
                    div().w(px(2.)).h(px(18.)).rounded(px(1.)).bg(
                        if task.state == TaskState::Done {
                            p.accent.opacity(0.45)
                        } else {
                            p.border
                        },
                    )
                });
            let rail = v_flex()
                .flex_none()
                .w(px(20.))
                .items_center()
                .child(node)
                .children(stem);
            let text = h_flex()
                .flex_1()
                .min_w_0()
                .items_start()
                .gap(px(5.))
                .pb(px(12.))
                .text_size(px(13.5))
                .line_height(px(19.))
                .font_weight(if task.state == TaskState::Now {
                    FontWeight::BOLD
                } else {
                    FontWeight::SEMIBOLD
                })
                .text_color(text_color)
                .child(
                    div()
                        .min_w_0()
                        .when(task.state == TaskState::Done, |d| d.line_through())
                        .child(task.text.clone()),
                )
                .when(task.state == TaskState::Now, |d| {
                    d.child(
                        div()
                            .flex_none()
                            .px(px(6.))
                            .rounded_full()
                            .bg(p.danger_soft)
                            .text_size(px(10.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(p.red)
                            .child("Now"),
                    )
                });
            h_flex()
                .w_full()
                .items_start()
                .gap(px(11.))
                .child(rail)
                .child(text)
        });
        let drawer = v_flex()
            .id("tasks-drawer")
            .flex_none()
            .w(px(300.))
            .h_full()
            .border_l_1()
            .border_color(p.border)
            .bg(p.background)
            .px(px(16.))
            .py(px(14.))
            .gap(px(12.))
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .child(crate::ink::title(20.).child(tasks.heading()))
                    .child(close),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(rows),
            )
            .child(
                div()
                    .pt(px(9.))
                    .border_t_1()
                    .border_color(p.border)
                    .text_size(px(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.muted_foreground)
                    .child("Native harness plan · Zero extra prompts or tokens"),
            );
        #[cfg(all(test, feature = "test-support"))]
        let drawer = drawer.debug_selector(|| "tasks drawer".into());
        drawer.into_any_element()
    }
}
