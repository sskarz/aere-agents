// Changed for Aere Agents: new here.
//! The threads a coordinator proposes, on a card in its chat: each with its task, whole, and what starts it. Nothing begins before the person
//! says so. The words are the coordinator's: shown as such.

use super::cards::{TITLE_CHARACTERS, in_sight, one_line};
use crate::buttons::{self, Fits as _};
use crate::store::{AppStore, ThreadState};
use crate::theme::Palette;
use aere_wire::PlanStep;
use gpui_kit::component::button::Button;
use gpui_kit::component::{Disableable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, Entity, FontWeight, IntoElement, ParentElement as _, SharedString,
    Styled as _, Window, div, prelude::FluentBuilder as _, px,
};
use loft_client::model::ThreadModel;
use loft_protocol::{Item, RequestId};

/// How a step stands that the engine is making a thread of.
const BEGINS: &str = "…";

#[allow(clippy::too_many_arguments)]
pub(super) fn render(
    thread: &Entity<ThreadState>,
    store: &Entity<AppStore>,
    state: &ThreadState,
    model: &ThreadModel,
    item: &Item,
    steps: &[PlanStep],
    p: &Palette,
    cx: &App,
) -> AnyElement {
    let project = model.thread.project_id.clone();
    // It takes no press that was meant for what stood there before.
    let id = RequestId(item.id.0.clone());
    let is_starting = |step: usize| {
        let starts = |all: Option<usize>| state.plans_starting.contains(&(item.id.clone(), all));
        steps[step].started.is_none() && (starts(Some(step)) || starts(None))
    };
    let waits = |step: &usize| steps[*step].started.is_none() && !is_starting(*step);
    let waiting = (0..steps.len()).filter(waits).count();

    let named = |what: String, button: Button| {
        #[cfg(all(test, feature = "test-support"))]
        let button = {
            use gpui_kit::InteractiveElement as _;
            button.debug_selector(move || what)
        };
        #[cfg(not(all(test, feature = "test-support")))]
        let _ = what;
        button
    };
    let button = |look: fn(SharedString) -> Button, what: String, words: SharedString| {
        let button = look(SharedString::from(format!("plan-{what}-{}", item.id))).on_row();
        named(what, button).label(words)
    };
    let starts = |step: Option<usize>| {
        let (store, thread, project) = (store.clone(), thread.clone(), project.clone());
        let (card, id) = (item.id.clone(), id.clone());
        move |e: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut App| {
            if !crate::just_came::ignores(&store, &id, e, cx) {
                let (thread, project, card) = (thread.clone(), project.clone(), card.clone());
                store.update(cx, |s, cx| s.start_planned(thread, project, card, step, cx));
            }
        }
    };
    let opens = |number: &str| {
        let number = number.strip_prefix('t')?.parse::<u32>().ok()?;
        if item.thread_id.is_there().is_some() {
            return store.read(cx).numbered_there(&item.thread_id, number);
        }
        let threads = &store.read(cx).workspace.threads;
        let there = threads
            .iter()
            .find(|t| t.project_id == project && t.number() == Some(number));
        there.map(|t| t.id.clone())
    };

    let rows = steps.iter().enumerate().map(|(ix, step)| {
        let end = match &step.started {
            Some(number) if number != BEGINS => {
                let words = format!("Started {}", one_line(number, 12));
                let there = button(buttons::soft, format!("started {ix}"), words.into());
                match opens(number) {
                    Some(id) => {
                        let store = store.clone();
                        there.on_click(move |_, _, cx| {
                            store.update(cx, |s, cx| s.open_beside(id.clone(), cx));
                        })
                    }
                    None => there.disabled(true),
                }
            }
            None if !is_starting(ix) => {
                button(buttons::soft, format!("start {ix}"), "Start".into())
                    .on_click(starts(Some(ix)))
            }
            _ => button(buttons::bare, format!("starting {ix}"), "Starting…".into()).disabled(true),
        };
        h_flex()
            .w_full()
            .gap(px(9.))
            .items_start()
            .child(div().flex_none().pt(px(2.)).child(crate::brand::agent_logo(
                &step.agent,
                px(17.),
                p,
            )))
            .child({
                // All of it: Start sends all of it.
                let (title, task) = (
                    crate::text::plain_summary(&step.title, TITLE_CHARACTERS),
                    in_sight(&step.task),
                );
                let said = crate::reader::words(
                    format!("plan-step-said-{}-{ix}", item.id),
                    None,
                    &task,
                    std::sync::Arc::new(|url, _, cx| crate::file_links::open_outside(url, cx)),
                );
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        crate::reader::line(("step", ix), title).font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(
                        div()
                            .relative()
                            .min_w_0()
                            .text_sm()
                            .text_color(p.muted_foreground)
                            .children(said)
                            .child(
                                crate::text::rendered(
                                    SharedString::from(format!("plan-step-md-{}-{ix}", item.id)),
                                    task,
                                    p,
                                )
                                .selectable(true),
                            ),
                    )
            })
            .child(div().flex_none().child(crate::reader::press::answers(end)))
    });
    let threads = if steps.len() == 1 {
        "thread"
    } else {
        "threads"
    };
    v_flex()
        .relative()
        .child(crate::just_came::guard(store, &id, cx))
        .p(px(18.))
        .gap(px(12.))
        // It waits for the person, as other cards do, but nobody is held up.
        .child(crate::ink::sheet(
            if waiting > 0 { p.foreground } else { p.border },
            p,
        ))
        .child(
            v_flex()
                .child(
                    crate::reader::title(format!("Plan · {} {threads}", steps.len()))
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.muted_foreground),
                )
                .child(crate::reader::text("Nothing starts until you press Start.")),
        )
        .children(rows)
        .when(waiting > 0 && steps.len() > 1, |d| {
            d.child(
                h_flex().justify_end().child(crate::reader::press::answers(
                    button(buttons::main, "start all".into(), "Start all".into())
                        .on_click(starts(None)),
                )),
            )
        })
        .into_any_element()
}
