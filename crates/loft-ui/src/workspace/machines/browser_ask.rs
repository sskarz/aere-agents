// Changed for Aere Agents: new here.
//! The card that asks the person here whether an agent of another machine may use this computer's
//! browser for one of its chats (`Machine::browser_ask`). Nothing is allowed unless Allow is pressed.

use super::super::*;
use super::*;
use crate::buttons::{self, Tip as _};
use gpui_kit::{AnyElement, ParentElement as _, Styled as _, div, h_flex, px, v_flex};

/// As far in as a machine's rows stand, under its picture.
const INDENT: f32 = 21.;

/// `machine` has an agent asking; Allow or Don't Allow answers it on that machine.
pub(super) fn card(
    store: &Entity<AppStore>,
    machine: &Machine,
    ask: &MachineBrowserAsk,
    p: &Palette,
) -> AnyElement {
    let name = machine.name.clone();
    let agent = crate::command_text::line(&ask.agent, 40);
    let origin = crate::command_text::line(&ask.origin, 80);
    let answer = {
        let store = store.clone();
        move |allow: bool| {
            let (store, machine, id) = (store.clone(), machine.id.clone(), ask.id.clone());
            move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut App| {
                store.update(cx, |s, cx| {
                    s.do_there(
                        &machine,
                        MachineAct::AnswerBrowser {
                            id: id.clone(),
                            allow,
                        },
                        cx,
                    );
                });
            }
        }
    };
    let title = format!("Let {name}\u{2019}s {agent} use this browser?");
    let no = buttons::soft(SharedString::from(format!("browser-ask-no-{}", machine.id)))
        .label("Don\u{2019}t Allow")
        .accessibility_label(format!(
            "Don\u{2019}t let {name}\u{2019}s agents use this browser"
        ))
        .on_click(answer(false));
    let yes = buttons::main(SharedString::from(format!(
        "browser-ask-yes-{}",
        machine.id
    )))
    .label("Allow")
    .accessibility_label(format!(
        "Let {name}\u{2019}s agent use this browser for {origin}"
    ))
    .on_click(answer(true));
    v_flex()
        .id(SharedString::from(format!("browser-ask-{}", machine.id)))
        .flex_none()
        .mx(px(INDENT))
        .my(px(4.))
        .p(px(8.))
        .gap_1()
        .rounded(px(8.))
        .bg(p.muted)
        .child(
            div()
                .id(SharedString::from(format!(
                    "browser-ask-title-{}",
                    machine.id
                )))
                .text_sm()
                .says(title.clone())
                .child(title),
        )
        .child(
            div()
                .id(SharedString::from(format!(
                    "browser-ask-site-{}",
                    machine.id
                )))
                .text_xs()
                .text_color(p.muted_foreground)
                .reads(origin.clone())
                .child(origin),
        )
        .child(h_flex().gap_1().justify_end().child(no).child(yes))
        .into_any_element()
}
