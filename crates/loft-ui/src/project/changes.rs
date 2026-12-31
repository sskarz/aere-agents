// Changed for Aere Agents: new here.
//! What agents changed about their project (`docs/project-changes.md`): the line in the chat with its Undo, and in the project's settings whether
//! they may, with a row for each change that can be undone or put back.

use super::given::Given;
use crate::buttons::{self, Fits as _};
use crate::settings::project_card::{block, row};
use crate::store::{AppStore, request_in};
use crate::theme::Palette;
use aere_wire::UNDO;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::h_flex;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::v_flex;
use gpui_kit::{
    AnyElement, App, ClickEvent, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, Styled as _, Subscription, Window, div,
    prelude::FluentBuilder as _, px,
};
use loft_protocol::{
    AgentsMay, ContextChange, ErrorBody, Item, MachineAct, MadeChange, ProjectId, Request,
    Response, ThreadId,
};

const TITLE: usize = 200;

impl AppStore {
    /// Undo on the line of a change, in the chat it was asked for in. `card`: as the engine has it, here or on another machine.
    fn undo_change(
        &mut self,
        chat: &ThreadId,
        project_id: ProjectId,
        card: &serde_json::Value,
        id: String,
        cx: &mut Context<Self>,
    ) {
        if !self.undoing.insert(id.clone()) {
            return;
        }
        cx.notify();
        let Some((machine, there)) = chat.is_there() else {
            let undo = Request::SetChangeUndone {
                project_id,
                id: id.clone(),
                is_undone: true,
            };
            return self.request_result(undo, cx, move |store, result, cx| {
                store.undoing.remove(&id);
                if let Err(err) = result {
                    store.fail(err.message, cx);
                }
                cx.notify();
            });
        };
        let act = MachineAct::Card {
            chat: there.to_owned(),
            card: card["id"].as_str().unwrap_or_default().to_owned(),
            action: Some(UNDO.to_owned()),
            words: None,
        };
        self.act_there(machine, act, cx, move |store, result, cx| {
            store.undoing.remove(&id);
            if let Err(why) = result {
                store.fail(why, cx);
            }
            cx.notify();
        });
    }
}

/// "Parcels added to Shop", with Undo while it is there.
pub(super) fn line(
    store: &Entity<AppStore>,
    item: &Item,
    project: &ProjectId,
    card: &serde_json::Value,
    (record, words, state): (Option<String>, &str, &str),
    p: &Palette,
    cx: &App,
) -> AnyElement {
    let undo = record.filter(|_| state == "done").map(|id| {
        let is_busy = store.read(cx).undoing.contains(&id);
        let (store, chat) = (store.clone(), item.thread_id.clone());
        let (project, card) = (project.clone(), card.clone());
        buttons::bare(SharedString::from(format!("undo-{}", item.id)))
            .low()
            .label("Undo")
            .disabled(is_busy)
            .debug_selector(|| "undo change".into())
            .on_click(move |_, _, cx| {
                let (project, id) = (project.clone(), id.clone());
                store.update(cx, |store, cx| {
                    store.undo_change(&chat, project, &card, id, cx)
                });
            })
    });
    h_flex()
        .debug_selector(|| "change line".into())
        .flex_wrap()
        .items_center()
        .min_h(px(24.))
        .gap_x(px(2.))
        .text_sm()
        .text_color(p.muted_foreground)
        .child(
            (div().min_w_0().max_w_full()).child(crate::command_text::words_on_a_line(words, 800)),
        )
        .children(undo)
        .into_any_element()
}

/// "Agents may change this project", and what they changed. Part of the project's settings.
pub(crate) struct ChangesView {
    store: Entity<AppStore>,
    project: ProjectId,
    given: Entity<Given>,
    /// The one that is being undone or put back.
    busy: Option<String>,
    /// What came of the last one, where there is more to say; and whether that is why it couldn't be done.
    said: Option<(SharedString, bool)>,
    _sub: Subscription,
}

impl ChangesView {
    pub fn new(
        store: Entity<AppStore>,
        project: ProjectId,
        given: Entity<Given>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            _sub: cx.observe(&given, |_, _, cx| cx.notify()),
            store,
            project,
            given,
            busy: None,
            said: None,
        }
    }

    fn lets(&mut self, may: AgentsMay, cx: &mut Context<Self>) {
        self.said = None;
        let view = cx.weak_entity();
        self.given.update(cx, |given, cx| {
            given.change(ContextChange::AgentsMay { may }, cx, move |problem, cx| {
                let Some(problem) = problem else { return };
                _ = view.update(cx, |this, cx| {
                    this.said = Some((problem, true));
                    cx.notify();
                });
            });
        });
        cx.notify();
    }

    fn turns(&mut self, change: &MadeChange, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(change.id.clone());
        self.said = None;
        let turn = Request::SetChangeUndone {
            project_id: self.project.clone(),
            id: change.id.clone(),
            is_undone: !change.is_undone,
        };
        let store = self.store.clone();
        request_in(&store, turn, cx, Self::turned);
        cx.notify();
    }

    fn turned(&mut self, answer: Result<Response, ErrorBody>, cx: &mut Context<Self>) {
        self.busy = None;
        // (The list hears by itself what is so now.)
        self.said = match answer {
            Ok(Response::ChangeSet { left }) => left.map(|left| (left.into(), false)),
            Ok(_) => None,
            Err(err) => Some((err.message.into(), true)),
        };
        cx.notify();
    }

    fn menu(&self, now: AgentsMay, is_away: bool, cx: &mut Context<Self>) -> AnyElement {
        let view = cx.entity();
        let menu = buttons::pop_up("agents-may")
            .debug_selector(|| "agents may".into())
            .label(now.name())
            .disabled(is_away)
            .dropdown_menu(move |menu, _, _| {
                AgentsMay::ALL.into_iter().fold(menu, |menu, may| {
                    let view = view.clone();
                    let item = PopupMenuItem::new(may.name()).checked(may == now);
                    menu.item(item.on_click(move |_, _, cx| {
                        view.update(cx, |this, cx| this.lets(may, cx));
                    }))
                })
            });
        menu.into_any_element()
    }

    fn change(
        &self,
        at: usize,
        change: &MadeChange,
        is_away: bool,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let line = |text: &str| crate::command_text::words_on_a_line(text, TITLE);
        let at_ms = chrono::DateTime::from_timestamp_millis(change.at_ms);
        let when = at_ms.map(|at| {
            let at = at.with_timezone(&chrono::Local);
            at.format(" \u{b7} %b %-d, %Y at %-I:%M %p").to_string()
        });
        let undone = if change.is_undone {
            " \u{b7} Undone"
        } else {
            ""
        };
        let by = format!("{}{}{undone}", line(&change.by), when.unwrap_or_default());
        let turned = change.clone();
        let button = buttons::flat(("turn-change", at), cx)
            .debug_selector(move || format!("turn change {at}"))
            .label(match change.is_undone {
                true => "Put Back",
                false => "Undo",
            })
            .disabled(self.busy.is_some() || is_away && change.is_undone)
            .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                // (The second press of a double-click would take the first one back.)
                if e.click_count() < 2 {
                    this.turns(&turned, cx);
                }
            }));
        row(line(&change.title), by, button.into_any_element(), p)
    }
}

impl Render for ChangesView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let Some(context) = self.given.read(cx).context.clone() else {
            return v_flex();
        };
        let project = self.store.read(cx).project(&self.project);
        let is_away = project.is_some_and(|project| project.is_archived);
        let menu = self.menu(context.agents_may, is_away, cx);
        let may = block(
            "",
            vec![row("Agents may change this project", "", menu, &p)],
            &p,
        );
        let changes = context.changes.iter().enumerate();
        let changes = changes.map(|(at, change)| self.change(at, change, is_away, &p, cx));
        let changes: Vec<_> = changes.collect();
        let said = self.said.clone().map(|(words, is_problem)| {
            div()
                .debug_selector(|| "said of a change".into())
                .px(px(3.))
                .text_size(px(12.5))
                .text_color(if is_problem {
                    p.danger
                } else {
                    p.muted_foreground
                })
                .child(crate::command_text::words_on_a_line(&words, 600))
        });
        v_flex()
            .w_full()
            .gap(px(18.))
            .child(may)
            .when(!changes.is_empty() || said.is_some(), |d| {
                d.child(
                    v_flex()
                        .gap(px(8.))
                        .when(!changes.is_empty(), |d| {
                            d.child(block("Changed by agents", changes, &p))
                        })
                        .children(said),
                )
            })
    }
}
