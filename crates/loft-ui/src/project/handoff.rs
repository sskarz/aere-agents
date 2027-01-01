// Changed for Aere Agents: new here.
//! Quiet single-line coordinator handoff disclosure (`a23` Option A).

use crate::press::ClaimsPress as _;
use crate::reader::Says as _;
use crate::store::{AppStore, StoreEvent};
use crate::theme::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable as _, h_flex};
use gpui_kit::{
    AnyElement, Entity, InteractiveElement as _, IntoElement as _, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _, px,
};
use loft_client::model::ThreadModel;
use loft_protocol::{ProjectId, Thread, ThreadStatus};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Summary {
    pub active: usize,
    pub total: usize,
    pub handoffs: usize,
}

impl Summary {
    pub(crate) fn words(self) -> Option<String> {
        if self.active > 0 {
            let threads = if self.active == 1 {
                "1 thread".to_owned()
            } else {
                format!("{} threads", self.active)
            };
            return Some(format!("Working \u{b7} {threads}"));
        }
        if self.handoffs > 0 && self.total > 0 {
            let handoffs = if self.handoffs == 1 {
                "1 handoff".to_owned()
            } else {
                format!("{} handoffs", self.handoffs)
            };
            let threads = if self.total == 1 {
                "1 thread".to_owned()
            } else {
                format!("{} threads", self.total)
            };
            return Some(format!("{handoffs} \u{b7} {threads}"));
        }
        None
    }

    pub(crate) fn is_live(self) -> bool {
        self.active > 0
    }
}

fn is_working(thread: &Thread) -> bool {
    matches!(thread.status, ThreadStatus::Running)
        || thread.is_waiting()
        || thread.limit.as_ref().is_some_and(|limit| limit.resume)
}

pub(crate) fn summarize(threads: &[Thread], project: &ProjectId, handoffs: usize) -> Summary {
    let listed = threads
        .iter()
        .filter(|thread| thread.project_id == *project && crate::project::list::is_listed(thread));
    let mut total = 0usize;
    let mut active = 0usize;
    for thread in listed {
        total += 1;
        if is_working(thread) {
            active += 1;
        }
    }
    Summary {
        active,
        total,
        handoffs,
    }
}

pub(crate) fn summary_of(
    model: &ThreadModel,
    passing: &crate::project::passing::Lines,
    there: &AppStore,
) -> Option<Summary> {
    if !model.thread.is_coordinator() {
        return None;
    }
    let project = there
        .workspace
        .projects
        .iter()
        .find(|project| project.id == model.thread.project_id)?;
    if there.is_chats(project) {
        return None;
    }
    let summary = summarize(
        &there.workspace.threads,
        &model.thread.project_id,
        passing.handoffs(),
    );
    summary.words().map(|_| summary)
}

pub(crate) fn render(summary: Summary, store: Entity<AppStore>, p: &Palette) -> Option<AnyElement> {
    let words = summary.words()?;
    let line = h_flex()
        .id("handoff-disclosure")
        .h(px(30.))
        .px(px(4.))
        .gap(px(7.))
        .items_center()
        .rounded(px(7.))
        .cursor_pointer()
        .text_size(px(13.))
        .font_weight(gpui_kit::FontWeight::MEDIUM)
        .text_color(p.muted_foreground)
        .hover(|d| d.bg(p.hover).text_color(p.foreground))
        .says(words.clone())
        .when(summary.is_live(), |d| {
            d.child(div().flex_none().size(px(6.5)).rounded_full().bg(p.accent))
        })
        .child(div().min_w_0().truncate().child(words))
        .child(Icon::new(IconName::ChevronRight).xsmall().flex_none())
        .claims_press()
        .on_click(move |_, _, cx| {
            store.update(cx, |_, cx| cx.emit(StoreEvent::ShowThreads));
        });
    #[cfg(all(test, feature = "test-support"))]
    let line = line.debug_selector(|| "handoff disclosure".into());
    Some(
        div()
            .flex_none()
            .w_full()
            .pb(px(12.))
            .child(line)
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quiet_handoff_uses_active_count_live_and_totals_once_settled() {
        let live = Summary {
            active: 3,
            total: 5,
            handoffs: 12,
        };
        assert_eq!(live.words().as_deref(), Some("Working \u{b7} 3 threads"));
        assert!(live.is_live());
        let settled = Summary {
            active: 0,
            total: 5,
            handoffs: 12,
        };
        assert_eq!(
            settled.words().as_deref(),
            Some("12 handoffs \u{b7} 5 threads")
        );
        assert!(!settled.is_live());
        assert_eq!(
            Summary {
                active: 1,
                total: 1,
                handoffs: 1
            }
            .words()
            .as_deref(),
            Some("Working \u{b7} 1 thread")
        );
        assert_eq!(
            Summary {
                active: 0,
                total: 1,
                handoffs: 1
            }
            .words()
            .as_deref(),
            Some("1 handoff \u{b7} 1 thread")
        );
        assert_eq!(Summary::default().words(), None);
    }
}
