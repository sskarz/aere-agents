// Added for Aere Agents.
//! In a chat's header, while its agent may work on another machine of the person's: which one, and a press takes that back
//! (`docs/agents-on-other-machines.md`).

use super::machines::picture::picture;
use crate::buttons;
use crate::store::AppStore;
use crate::theme::Palette;
use gpui_kit::component::h_flex;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::{
    AnyElement, App, Entity, FontWeight, InteractiveElement as _, IntoElement as _,
    ParentElement as _, SharedString, Styled as _, div, prelude::FluentBuilder as _, px,
};
use loft_protocol::{MachineAct, OnMachine, Request, ThreadId};

/// The longest name on it.
const NAME: usize = 60;

/// `None`: it works only where it is. `is_small`: only the picture, where there is no room for a name.
pub(super) fn chip(
    chat: &ThreadId,
    on: &[OnMachine],
    is_small: bool,
    store: &Entity<AppStore>,
    p: &Palette,
    cx: &App,
) -> Option<AnyElement> {
    let first = on.first()?;
    let name = |on: &OnMachine| crate::command_text::line(&on.name, NAME);
    // (A chat on another machine names others by ids of its own.)
    let others = &store.read(cx).other_machines;
    let kind = others.get(&first.id).map_or("", |machine| &machine.kind);
    let shown = match on {
        [one] => name(one),
        all => format!("{} machines", all.len()),
    };
    let all: Vec<String> = on.iter().map(name).collect();
    let tip = format!("Works on {}", all.join(", "));
    let (chat, store, on) = (chat.clone(), store.clone(), on.to_vec());
    let button = buttons::soft(SharedString::from(format!("works-on-{}", chat.as_str())))
        .h(px(26.))
        .px(px(7.))
        .rounded(px(12.))
        .debug_selector({
            let tip = tip.clone();
            move || tip
        })
        .accessibility_label(tip.clone())
        .tooltip(tip)
        .child(
            h_flex()
                .gap(px(5.))
                .items_center()
                .child(
                    div()
                        .flex_none()
                        .w(px(20.))
                        .child(picture(kind, &first.name, 20., p.dark)),
                )
                .when(!is_small, |d| {
                    d.child(
                        div()
                            .max_w(px(150.))
                            .truncate()
                            .text_size(super::side_rows::words(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(shown),
                    )
                }),
        )
        .dropdown_menu(move |menu, _, _| {
            on.iter().fold(menu, |menu, one| {
                let words = match &on[..] {
                    [_] => "Stop Working There".to_owned(),
                    _ => format!("Stop Working on {}", name(one)),
                };
                let (chat, store, machine) = (chat.clone(), store.clone(), one.id.clone());
                menu.item(PopupMenuItem::new(words).on_click(move |_, _, cx| {
                    let (chat, machine) = (chat.clone(), machine.clone());
                    store.update(cx, |store, cx| store.leaves_machine(chat, machine, cx));
                }))
            })
        });
    Some(div().flex_none().child(button).into_any_element())
}

impl AppStore {
    /// "Stop Working There": what the chat's agent has running on that machine ends.
    fn leaves_machine(
        &mut self,
        thread_id: ThreadId,
        machine: String,
        cx: &mut gpui_kit::Context<Self>,
    ) {
        if let Some((there, chat)) = thread_id.is_there() {
            let chat = chat.to_owned();
            let act = MachineAct::StopWork { chat, machine };
            return self.do_there(there, act, cx);
        }
        let stop = Request::StopMachineWork { thread_id, machine };
        self.request(stop, cx, |_, _, _| {});
    }
}
