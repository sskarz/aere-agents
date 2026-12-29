// Changed for Aere Agents: new here.
//! What shows by itself only with `ui.extras` is all here too: what the buttons under an answer, the ticks beside a chat, the pickers
//! of a new one and the menus do.

use super::{Entry, entry};
use crate::items;
use crate::panel::Tab;
use crate::store::{AppStore, is_news};
use crate::workspace::{Dictate, peek_text};
use gpui_kit::assets::IconName;
use gpui_kit::{App, ClipboardItem, Entity};
use loft_client::model::ThreadModel;
use loft_protocol::{Item, ItemBody, Thread, ThreadStatus, ThreadWorkspace};

/// So many of the person's messages, the newest, can be gone to by name. (What is typed finds the others.)
const MESSAGES: usize = 100;

/// So many chats can be opened beside the one that shows, the ones used last.
const CHATS: usize = 100;

fn model_of<'a>(store: &AppStore, thread: &Thread, cx: &'a App) -> Option<&'a ThreadModel> {
    let state = store.threads.get(&thread.id)?;
    state.read(cx).model.as_ref()
}

/// Of the chat that shows.
pub(super) fn of_chat(
    entity: &Entity<AppStore>,
    store: &AppStore,
    thread: &Thread,
    cx: &App,
) -> Vec<Entry> {
    let id = &thread.id;
    let mut all = Vec::new();
    if let Some(model) = model_of(store, thread, cx) {
        all.extend(of_last_answer(entity, model));
        // (An unfinished one's place is its own; so is that of a chat outside projects, which says it on a line.)
        let can_move = model.items.is_empty()
            && thread.parent.is_none()
            && thread.folder.is_none()
            && !thread.is_coordinator()
            && (store.project(&thread.project_id)).is_some_and(|project| !store.is_chats(project));
        if can_move {
            all.extend(of_place(thread));
        }
    }
    // What the card says of a thread, a project's page says itself.
    if store.selected.as_ref() == Some(id) && !thread.is_coordinator() {
        all.push(entry(
            "Show details",
            IconName::Info,
            None,
            |v, window, cx| v.toggle_details(window, cx),
        ));
    }
    if store.voice.enabled {
        all.push(entry(
            "Dictate",
            IconName::Mic,
            Some(Box::new(Dictate)),
            |v, window, cx| v.toggle_dictation(window, cx),
        ));
    }
    if !thread.is_coordinator() {
        let is_pinned = store.pinned_threads.contains(id);
        let (words, icon) = match is_pinned {
            true => ("Unpin this chat", IconName::PinOff),
            false => ("Pin this chat", IconName::Pin),
        };
        let of = id.clone();
        all.push(entry(words, icon, None, move |v, _, cx| {
            let of = std::slice::from_ref(&of);
            v.store
                .update(cx, |s, cx| s.set_threads_pinned(of, !is_pinned, cx));
        }));
        all.push(entry(
            "Select several chats",
            IconName::ListChecks,
            None,
            |v, _, cx| v.picks_several(cx),
        ));
    }
    if let ThreadWorkspace::Worktree { branch, .. } = &thread.workspace {
        let branch = branch.clone();
        all.push(entry(
            "Copy branch name",
            IconName::Copy,
            None,
            move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(branch.clone())),
        ));
    }
    let of = id.clone();
    all.push(entry(
        "Copy thread ID",
        IconName::Hash,
        None,
        move |_, window, cx| crate::workspace::copy_id(&of, window, cx),
    ));
    // As the panel's + menu does: one more, whatever is open there.
    let mut kinds = vec![
        (
            "New browser tab in the side panel",
            IconName::Globe,
            Tab::Browser,
        ),
        (
            "New terminal in the side panel",
            IconName::SquareTerminal,
            Tab::Terminal,
        ),
    ];
    if store.pages_allowed() {
        kinds.push((
            "New device tab in the side panel",
            IconName::Smartphone,
            Tab::Device,
        ));
    }
    for (words, icon, kind) in kinds {
        all.push(entry(words, icon, None, move |v, window, cx| {
            v.add_tab(kind.clone(), window, cx)
        }));
    }
    all
}

/// What stands under the last answer.
fn of_last_answer(entity: &Entity<AppStore>, model: &ThreadModel) -> Vec<Entry> {
    let mut all = Vec::new();
    let id = &model.thread.id;
    if let Some(turn) = items::can_retry(model) {
        let (id, turn) = (id.clone(), turn.id.clone());
        all.push(entry(
            "Retry the last message",
            IconName::RotateCcw,
            None,
            move |v, _, cx| {
                let (id, turn) = (id.clone(), turn.clone());
                v.store.update(cx, |s, cx| s.retry_turn(id, turn, cx));
            },
        ));
    }
    let reply = (model.turns.iter().rev()).find_map(|turn| items::reply_of(model, turn));
    if let Some(reply) = reply {
        all.push(entry(
            "Copy the last answer",
            IconName::Copy,
            None,
            move |_, _, cx| {
                let reply = crate::media::to_copy(&reply).into_owned();
                cx.write_to_clipboard(ClipboardItem::new_string(reply));
            },
        ));
    }
    let Some(last) = model.turns.last() else {
        return all;
    };
    if last.changes.as_ref().is_some_and(|files| !files.is_empty()) {
        let (id, turn) = (id.clone(), last.id.clone());
        all.push(entry(
            "Files changed by the last answer",
            IconName::SquarePen,
            None,
            move |v, _, cx| {
                let (id, turn) = (id.clone(), turn.clone());
                v.store
                    .update(cx, |s, cx| s.open_turn_diff(id, turn, None, cx));
            },
        ));
    }
    if last.checkpoint_before.is_some() && model.running_turn().is_none() {
        let (store, id, turn) = (entity.clone(), id.clone(), last.id.clone());
        all.push(entry(
            "Undo the last answer's changes…",
            IconName::RotateCw,
            None,
            move |_, window, cx| {
                items::confirm_revert(store.clone(), id.clone(), turn.clone(), 0, window, cx)
            },
        ));
    }
    all
}

/// Where a chat of a project that hasn't begun will work.
fn of_place(thread: &Thread) -> [Entry; 3] {
    let place = |is_worktree: bool, words, icon| {
        let id = thread.id.clone();
        entry(words, icon, None, move |v, _, cx| {
            v.asks_place(&id, is_worktree, cx)
        })
    };
    let id = thread.id.clone();
    [
        place(false, "Work in the project's folder", IconName::Laptop),
        place(true, "Work in a new worktree", IconName::GitBranch),
        entry(
            "Choose the branch it starts from…",
            IconName::GitBranch,
            None,
            move |v, _, cx| v.asks_branch(&id, cx),
        ),
    ]
}

/// The chats that aren't on the screen, the ones used last first: each beside what is there.
pub(super) fn beside(store: &AppStore) -> Vec<Entry> {
    // With nothing open there is nothing to stand beside.
    if store.active_thread().is_none() {
        return Vec::new();
    }
    let (away, panes) = (store.away(), store.panes());
    let can_open = |thread: &&Thread| {
        thread.status != ThreadStatus::Archived
            && (thread.is_started() || thread.draft_text().is_some())
            && !away.contains(&thread.project_id)
            && !panes.contains(&thread.id)
    };
    let to = |thread: &Thread| {
        let id = thread.id.clone();
        entry(
            format!("Open in new pane: {}", store.title_of(thread)),
            IconName::Columns2,
            None,
            move |v, _, cx| v.store.update(cx, |s, cx| s.open_pane(id.clone(), cx)),
        )
    };
    let threads = store.workspace.threads.iter();
    threads.filter(can_open).take(CHATS).map(to).collect()
}

/// The person's own messages in the chat that shows, the newest first.
pub(super) fn messages(store: &AppStore, thread: &Thread, cx: &App) -> Vec<Entry> {
    let Some(model) = model_of(store, thread, cx) else {
        return Vec::new();
    };
    let is_said =
        |item: &&Item| matches!(item.body, ItemBody::UserMessage { .. }) && !is_news(&item.body);
    let first = model.first_ordinal();
    // (Those of turns that aren't here yet come with them.)
    let earlier = (model.outline.iter().map(|o| &o.message))
        .filter(|item| first.is_none_or(|first| item.ordinal < first));
    let said: Vec<&Item> = earlier.chain(&model.items).filter(is_said).collect();
    // Nowhere to go with one alone.
    if said.len() < 2 {
        return Vec::new();
    }
    let to = |item: &Item| {
        let words = peek_text(item, None).0;
        let (thread, item) = (thread.id.clone(), item.id.clone());
        entry(
            format!("Go to: {words}"),
            IconName::MessageSquare,
            None,
            move |v, _, cx| {
                let thread = v.store.update(cx, |s, cx| s.ensure_thread(&thread, cx));
                thread.update(cx, |t, cx| t.reveal(item.clone(), cx));
            },
        )
    };
    said.into_iter().rev().take(MESSAGES).map(to).collect()
}

/// A project up to the top of the list, or not any more.
pub(super) fn pins(store: &AppStore) -> Vec<Entry> {
    let projects = store.workspace.projects.iter();
    let shown = projects.filter(|project| !store.is_chats(project) && !project.is_archived);
    let pin = |project: &loft_protocol::Project| {
        let id = project.id.clone();
        let (word, icon) = match store.pinned_projects.contains(&id) {
            true => ("Unpin", IconName::PinOff),
            false => ("Pin", IconName::Pin),
        };
        entry(
            format!("{word} project {}", project.name),
            icon,
            None,
            move |v, _, cx| {
                let id = id.clone();
                v.store.update(cx, |s, cx| s.toggle_pinned(id, cx));
            },
        )
    };
    shown.map(pin).collect()
}
