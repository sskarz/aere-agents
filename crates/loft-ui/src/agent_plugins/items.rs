// Changed for Aere Agents: new here.
//! What a project's chats have from the person's agents: the plugins, servers, apps and skills that are on in Settings ▸ Plugins & Skills, each
//! once with the agents that have it. The project's Context tab and its settings show them under "From your agents", and there the person turns
//! one off for this project's chats. The agents' own settings stay as they are.
//!
//! Commands, helper agents and instructions aren't here: they are the person's own words, and only Settings lists them.

use super::words;
use super::{AGENTS, Board};
use crate::project::given::called;
use crate::project::shared::names;
use crate::settings::project_card::{block, nothing};
use crate::store::AppStore;
use crate::theme::Palette;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, Div, Entity, InteractiveElement as _, IntoElement as _, ParentElement as _,
    Styled as _, Window, div, prelude::FluentBuilder as _, px,
};
pub(crate) use loft_protocol::agent_rows::{Group, Item, Items, Off};
use loft_protocol::{AgentRead, HarnessId};
use std::rc::Rc;

pub(crate) fn of(board: &Board) -> Items {
    Items::of(|agent| board.has(agent))
}

pub(crate) fn picture(
    item: &Item,
    store: &Entity<AppStore>,
    side: f32,
    p: &Palette,
    cx: &mut App,
) -> Div {
    words::draw(&item.picture, store, &item.name, side, p, cx)
}

/// What is said under them.
pub(crate) fn note(items: &Items, store: &AppStore) -> String {
    let of_them = match (items.all.is_empty(), items.is_loading) {
        (false, _) => "",
        (true, true) => "Looking at what your agents have…",
        (true, false) => "Nothing yet.",
    };
    let unread = match names(&items.unread, store) {
        names if names.is_empty() => String::new(),
        names => format!("Aere couldn’t read what {names} has."),
    };
    let said = [of_them, &unread].into_iter().filter(|it| !it.is_empty());
    said.collect::<Vec<_>>().join(" ")
}

/// The person looks at a project: what the agents have is read, if that is a while ago.
pub(crate) fn look(board: &Entity<Board>, cx: &mut App) {
    let board = board.downgrade();
    // (This may come from the store's own news.)
    cx.defer(move |cx| {
        _ = board.update(cx, |board, cx| {
            for agent in AGENTS {
                board.look(&HarnessId(agent.into()), AgentRead::Lately, cx);
            }
        });
    });
}

/// "From your agents" in a project's settings, with one switch for all the agents that have a thing. `turns`: the person wants the project's
/// chats to have it, or not.
pub(crate) fn from_agents(
    store: &Entity<AppStore>,
    items: &Items,
    off: Off,
    is_away: bool,
    turns: impl Fn(&Item, bool, &mut Window, &mut App) + 'static,
    p: &Palette,
    cx: &mut App,
) -> AnyElement {
    let turns = Rc::new(turns);
    let mut rows = Vec::new();
    for (ix, item) in items.all.iter().enumerate() {
        let (is_on, is_gone) = (item.is_on(off.0), item.is_gone(off.0));
        let line = {
            let store = store.read(cx);
            item.line(off, |agents| names(agents.iter().copied(), store))
        };
        let (turns, of) = (turns.clone(), item.clone());
        let switch = (item.can_turn() && !is_away).then(|| {
            let named = format!("turn {}", item.name);
            let switch = Switch::new(("agents-item", ix))
                .accessibility_label(format!("{}, on", item.name))
                .cursor_pointer()
                .small()
                .checked(is_on)
                .on_click(move |is_on: &bool, window, cx| turns(&of, *is_on, window, cx));
            div().debug_selector(move || named).child(switch)
        });
        let picture = picture(item, store, 36., p, cx);
        let line = div().truncate().text_size(px(13.)).child(line);
        let words = v_flex()
            .flex_1()
            .min_w_0()
            .child(called(item.name.clone()))
            .child(line.text_color(p.muted_foreground));
        rows.push(
            h_flex()
                .w_full()
                .h(px(56.))
                .px(px(14.))
                .gap(px(12.))
                .items_center()
                .child(picture.when(is_gone, |d| d.opacity(0.4)))
                .child(words)
                .children(switch)
                .into_any_element(),
        );
    }
    let note = note(items, store.read(cx));
    if !note.is_empty() {
        rows.push(nothing(note, p));
    }
    block("From your agents", rows, p)
}
