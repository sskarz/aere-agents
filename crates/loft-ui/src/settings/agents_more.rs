// Changed for Aere Agents: new here.
//! What else stands on Settings ▸ AI Agents: who works now, what was done,
//! and whether installed agents are looked at by themselves.

use super::SettingsView;
use super::look::{self, Boxes};
use crate::reader::Says as _;
use crate::store::AppStore;
use crate::theme::Palette;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, Context, ElementId, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _, px,
};
use loft_config::SettingValue;
use loft_protocol::{HarnessId, ItemBody, Thread, ThreadStatus};

const RUNNING_MAX: usize = 8;
const ACTIVITY_MAX: usize = 12;
const ITEMS_LOOKED_AT: usize = 80;

struct Activity {
    at: i64,
    agent: HarnessId,
    thread: String,
    text: String,
}

fn running_words(thread: &Thread) -> &'static str {
    match thread.status {
        ThreadStatus::Running => "Working",
        ThreadStatus::WaitingApproval => "Waiting for approval",
        _ if thread.is_waiting() => "Waiting on background work",
        _ => "Working",
    }
}

fn recent_activity(store: &AppStore, cx: &App) -> Vec<Activity> {
    let mut activities = Vec::new();
    for thread in &store.workspace.threads {
        let Some(state) = store.threads.get(&thread.id) else {
            continue;
        };
        let state = state.read(cx);
        let Some(model) = state.model.as_ref() else {
            continue;
        };
        let thread_title = store.title_of(thread);
        for item in model.items.iter().rev().take(ITEMS_LOOKED_AT) {
            let at = item.started_at_ms.unwrap_or(item.updated_at_ms);
            let text = if let Some(entry) = crate::project::perm_history::Entry::from_item(item) {
                use crate::project::perm_history::Decision;
                let verb = match entry.decision {
                    Decision::Allowed => "Allowed",
                    Decision::Denied => "Denied",
                    Decision::Cancelled => "Cancelled",
                };
                format!("{verb} {}", entry.action)
            } else if let ItemBody::ToolCall { tool, title, .. } = &item.body {
                let title = title.trim();
                if title.is_empty() {
                    tool.clone()
                } else {
                    title.to_owned()
                }
            } else {
                continue;
            };
            activities.push(Activity {
                at,
                agent: thread.harness.clone(),
                thread: thread_title.clone(),
                text,
            });
        }
    }
    activities.sort_by_key(|it| std::cmp::Reverse(it.at));
    activities.truncate(ACTIVITY_MAX);
    activities
}

/// One plain row of a list: its picture, a line and a quieter note under it.
fn list_row(
    id: impl Into<ElementId>,
    picture: Option<AnyElement>,
    title: String,
    note: String,
    p: &Palette,
) -> AnyElement {
    let says = match note.is_empty() {
        true => title.clone(),
        false => format!("{title}, {note}"),
    };
    h_flex()
        .id(id)
        .w_full()
        .min_w_0()
        .min_h(px(42.))
        .py(px(8.))
        .gap(px(10.))
        .items_center()
        .reads(says)
        .when_some(picture, |d, picture| {
            d.child(div().flex_none().child(picture))
        })
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(13.))
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .child(title),
                )
                .when(!note.is_empty(), |d| {
                    d.child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(p.muted_foreground)
                            .child(note),
                    )
                }),
        )
        .into_any_element()
}

impl SettingsView {
    pub(super) fn agents_more_page(
        &mut self,
        page: Boxes,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Boxes {
        let running = self.running_now_rows(p, cx);
        let activity = self.activity_rows(p, cx);
        page.part("Running now")
            .children(running)
            .part("Activity log")
            .children(activity)
            .part("")
            .child(self.connect_automatically_row(p, cx))
    }

    fn running_now_rows(&self, p: &Palette, cx: &App) -> Vec<AnyElement> {
        let store = self.store.read(cx);
        let mut threads: Vec<&Thread> = store
            .workspace
            .threads
            .iter()
            .filter(|thread| {
                matches!(
                    thread.status,
                    ThreadStatus::Running | ThreadStatus::WaitingApproval
                ) || thread.is_waiting()
            })
            .collect();
        threads.sort_by_key(|thread| std::cmp::Reverse(thread.updated_at_ms));
        if threads.is_empty() {
            return vec![look::quiet("No agent is working.", p)];
        }
        threads
            .into_iter()
            .take(RUNNING_MAX)
            .enumerate()
            .map(|(ix, thread)| {
                list_row(
                    ("running-now", ix),
                    Some(crate::brand::agent_logo(
                        thread.harness.as_str(),
                        px(18.),
                        p,
                    )),
                    store.title_of(thread),
                    running_words(thread).to_owned(),
                    p,
                )
            })
            .collect()
    }

    fn activity_rows(&self, p: &Palette, cx: &App) -> Vec<AnyElement> {
        let store = self.store.read(cx);
        let activities = recent_activity(store, cx);
        if activities.is_empty() {
            return vec![look::quiet("Nothing yet.", p)];
        }
        activities
            .into_iter()
            .enumerate()
            .map(|(ix, activity)| {
                list_row(
                    ("activity-row", ix),
                    Some(crate::brand::agent_logo(
                        activity.agent.as_str(),
                        px(16.),
                        p,
                    )),
                    activity.text,
                    activity.thread,
                    p,
                )
            })
            .collect()
    }

    fn connect_automatically_row(&mut self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let switch = Switch::new("agents-connect-automatically")
            .accessibility_label("Connect automatically")
            .cursor_pointer()
            .checked(self.config.agents.connect_automatically)
            .on_click(cx.listener(|this, on: &bool, _, cx| {
                let value = match *on {
                    true => SettingValue::Unset,
                    false => SettingValue::Bool(false),
                };
                this.write(&["agents", "connect_automatically"], value, false, cx);
                if *on {
                    this.looks_at_agents(cx);
                }
            }));
        let switch = div()
            .debug_selector(|| "agents-connect-automatically".into())
            .child(switch);
        self.toggle_row("Connect automatically", "", switch.into_any_element(), p)
    }
}
