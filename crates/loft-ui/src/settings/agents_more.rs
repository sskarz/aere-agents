// Changed for Aere Agents: new here.
//! What else stands on Settings ▸ AI Agents: who works now, what was done,
//! which apps may connect without asking, how many agents may work at once
//! and whether installed agents are looked at by themselves.

use super::SettingsView;
use super::look::{self, Boxes};
use crate::buttons::{self, Fits as _};
use crate::reader::Says as _;
use crate::store::AppStore;
use crate::theme::Palette;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, ElementId, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, div,
    prelude::FluentBuilder as _, px,
};
use loft_config::SettingValue;
use loft_protocol::{HarnessId, ItemBody, Thread, ThreadStatus};

const RUNNING_MAX: usize = 8;
const ACTIVITY_MAX: usize = 12;
const TRUSTED_MAX: usize = 12;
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

/// One plain row of a list: its picture, a line and what stands beside it.
fn list_row(
    id: impl Into<ElementId>,
    picture: Option<AnyElement>,
    title: String,
    note: String,
    control: Option<AnyElement>,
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
        .when_some(control, |d, control| {
            d.child(div().flex_none().child(control))
        })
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
        let apps = self.trusted_apps_rows(p, cx);
        page.part("Running now")
            .children(running)
            .part("Activity log")
            .children(activity)
            .part("Apps that connect without asking")
            .children(apps)
            .part("")
            .child(self.working_at_once_row(p, cx))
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
                    None,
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
                    None,
                    p,
                )
            })
            .collect()
    }

    fn trusted_apps_rows(&mut self, p: &Palette, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let apps = self.config.agents.trusted_apps.clone();
        if apps.is_empty() {
            return vec![look::quiet("None yet.", p)];
        }
        apps.into_iter()
            .take(TRUSTED_MAX)
            .enumerate()
            .map(|(ix, app)| {
                let id = SharedString::from(format!("agents-forget-app-{ix}"));
                let app_name = app.clone();
                let forget = buttons::flat(id, cx)
                    .low()
                    .label("Forget")
                    .accessibility_label(format!("Forget {app}"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let remaining: Vec<String> = this
                            .config
                            .agents
                            .trusted_apps
                            .iter()
                            .filter(|it| it.as_str() != app_name.as_str())
                            .cloned()
                            .collect();
                        let value = match remaining.is_empty() {
                            true => SettingValue::Unset,
                            false => SettingValue::List(remaining),
                        };
                        this.write(&["agents", "trusted_apps"], value, false, cx);
                    }));
                list_row(
                    ("trusted-app", ix),
                    None,
                    app,
                    String::new(),
                    Some(forget.into_any_element()),
                    p,
                )
            })
            .collect()
    }

    fn working_at_once_row(&mut self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        const CHOICES: [u8; 7] = [0, 1, 2, 3, 4, 6, 8];
        let current = self.config.agents.working_at_once;
        let label = |n: u8| match n {
            0 => "Automatic".to_owned(),
            n => n.to_string(),
        };
        let view = cx.entity();
        let picker = buttons::pop_up("agents-working-at-once")
            .label(label(current))
            .accessibility_label("Agents working at once")
            .debug_selector(|| "agents-working-at-once".into())
            .dropdown_menu(move |menu, _, _| {
                CHOICES.into_iter().fold(menu, |menu, n| {
                    let view = view.clone();
                    let item = PopupMenuItem::new(label(n)).checked(current == n).on_click(
                        move |_, _, cx| {
                            let value = match n {
                                0 => SettingValue::Unset,
                                n => SettingValue::Int(i64::from(n)),
                            };
                            view.update(cx, |this, cx| {
                                this.write(&["agents", "working_at_once"], value, false, cx);
                            });
                        },
                    );
                    menu.item(item)
                })
            });
        self.setting_row("Agents working at once", "", picker.into_any_element(), p)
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
