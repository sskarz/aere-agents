// Changed for Aere Agents: new here.
//! With `ui.extras` Aere Agents' tools are in the command bar too: what the buttons under an answer, the ticks beside a chat, the
//! pickers of a new one and the menus do.

use super::{Entry, entry};
use crate::command_text::words_on_a_line;
use crate::items;
use crate::panel::Tab;
use crate::store::{AppStore, is_news};
use crate::workspace::peek_text;
use gpui_kit::assets::IconName;
use gpui_kit::{App, ClipboardItem, Entity};
use loft_client::model::ThreadModel;
use loft_protocol::{Item, ItemBody, Thread, ThreadStatus, ThreadWorkspace, Turn, TurnStatus};

/// So many of the person's messages, the newest, can be gone to by name. (What is typed finds the others.)
const MESSAGES: usize = 100;

/// So many chats can be opened beside the one that shows, the ones used last.
const CHATS: usize = 100;

fn model_of<'a>(store: &AppStore, thread: &Thread, cx: &'a App) -> Option<&'a ThreadModel> {
    let state = store.threads.get(&thread.id)?;
    state.read(cx).model.as_ref()
}

/// Of the chat that shows.
pub(super) fn of_chat(store: &AppStore, thread: &Thread, cx: &App) -> Vec<Entry> {
    let id = &thread.id;
    let mut all = Vec::new();
    if let Some(model) = model_of(store, thread, cx) {
        all.extend(of_last_answer(model));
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
            "Toggle details",
            IconName::Info,
            None,
            |v, window, cx| v.toggle_details(window, cx),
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
    all
}

fn copies(reply: &str, cx: &mut App) {
    let reply = crate::media::to_copy(reply).into_owned();
    cx.write_to_clipboard(ClipboardItem::new_string(reply));
}

/// What stands under the last answer.
fn of_last_answer(model: &ThreadModel) -> Vec<Entry> {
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
    // (One that is still being written isn't an answer yet.)
    let over = (model.turns.iter().rev()).filter(|turn| turn.status != TurnStatus::Running);
    let reply = over.take(1).find_map(|turn| items::reply_of(model, turn));
    if let Some(reply) = reply {
        all.push(entry(
            "Copy the last answer",
            IconName::Copy,
            None,
            move |_, _, cx| copies(&reply, cx),
        ));
    }
    let last = model.turns.last();
    all.extend(last.and_then(|last| {
        let words = "Files changed by the last answer".into();
        changed(model, last, words)
    }));
    all
}

/// What is looked for less, or takes something back: after all else that goes by such words, so that Return on "changes" shows them.
pub(super) fn more(
    entity: &Entity<AppStore>,
    store: &AppStore,
    thread: &Thread,
    cx: &App,
) -> Vec<Entry> {
    let mut all = Vec::new();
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
    if let Some(model) = model_of(store, thread, cx)
        && let Some(last) = model.turns.last()
    {
        all.extend(undo(
            entity,
            model,
            last,
            0,
            "Undo the last answer's changes…".into(),
        ));
    }
    all
}

/// The files as they were before this turn, if that is kept and nothing works on them. It asks first.
fn undo(
    entity: &Entity<AppStore>,
    model: &ThreadModel,
    turn: &Turn,
    later: usize,
    words: String,
) -> Option<Entry> {
    let can_undo = turn.checkpoint_before.is_some() && model.running_turn().is_none();
    let (store, id, turn) = (entity.clone(), model.thread.id.clone(), turn.id.clone());
    can_undo.then(|| {
        entry(words, IconName::RotateCw, None, move |_, window, cx| {
            let (store, id, turn) = (store.clone(), id.clone(), turn.clone());
            items::confirm_revert(store, id, turn, later, true, window, cx)
        })
    })
}

/// The files that this turn changed, in the panel.
fn changed(model: &ThreadModel, turn: &Turn, words: String) -> Option<Entry> {
    let has_changed = (turn.changes.as_ref()).is_some_and(|files| !files.is_empty());
    let (id, turn) = (model.thread.id.clone(), turn.id.clone());
    has_changed.then(|| {
        entry(words, IconName::SquarePen, None, move |v, _, cx| {
            let (id, turn) = (id.clone(), turn.clone());
            v.store
                .update(cx, |s, cx| s.open_turn_diff(id, turn, None, cx));
        })
    })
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

/// The messages in the chat that shows, the newest first: to go to, and what stands under the answers to the earlier ones.
pub(super) fn messages(
    entity: &Entity<AppStore>,
    store: &AppStore,
    thread: &Thread,
    cx: &App,
) -> Vec<Entry> {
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
    let to = |item: &Item| {
        let words = named(item);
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
    let mut all: Vec<Entry> = said
        .iter()
        .rev()
        // (Nowhere to go with one alone.)
        .take(if said.len() < 2 { 0 } else { MESSAGES })
        .map(|item| to(item))
        .collect();
    // (The last answer's have names of their own.)
    let turns: Vec<(usize, &Turn)> = model
        .turns
        .iter()
        .enumerate()
        .rev()
        .skip(1)
        .take(MESSAGES)
        .map(|(at, turn)| (model.turns.len() - 1 - at, turn))
        .collect();
    // Collect each recent turn's first user message and assistant reply text in
    // one linear pass instead of scanning `model.items` once per turn.
    let mut by_turn: std::collections::HashMap<&loft_protocol::TurnId, (Option<&Item>, Vec<&str>)> =
        turns
            .iter()
            .map(|(_, turn)| (&turn.id, (None, Vec::new())))
            .collect();
    if !by_turn.is_empty() {
        for item in &model.items {
            let Some(turn_id) = item.turn_id.as_ref() else {
                continue;
            };
            let Some((asked, replies)) = by_turn.get_mut(turn_id) else {
                continue;
            };
            match &item.body {
                ItemBody::UserMessage { .. } if asked.is_none() => *asked = Some(item),
                ItemBody::AssistantMessage { text }
                    if item.parent_id.is_none() && !text.trim().is_empty() =>
                {
                    replies.push(text.as_str());
                }
                _ => {}
            }
        }
    }
    let earlier: Vec<_> = turns
        .into_iter()
        .filter_map(|(later, turn)| {
            let (asked, replies) = by_turn.remove(&turn.id).unwrap_or_default();
            let reply = (!replies.is_empty()).then(|| replies.join("\n\n"));
            // A turn that the agent began by itself goes by how its answer begins.
            let words = match asked {
                Some(item) => named(item),
                None => words_on_a_line(reply.as_deref()?.trim_start(), 90),
            };
            Some((later, turn, words, reply))
        })
        .collect();
    let may_fork = model.running_turn().is_none()
        && !thread.is_coordinator()
        && thread.id.is_there().is_none();
    all.extend(
        earlier
            .iter()
            .filter(|_| may_fork)
            .map(|(_, turn, words, _)| {
                let (id, agent, turn_id) = (
                    thread.id.clone(),
                    items::whose_turn(model, turn).0,
                    turn.id.clone(),
                );
                entry(
                    format!("Fork after: {words}"),
                    IconName::GitFork,
                    None,
                    move |v, _, cx| {
                        let (id, agent, at) = (id.clone(), agent.clone(), Some(turn_id.clone()));
                        v.store.update(cx, |s, cx| s.fork_thread(id, agent, at, cx));
                    },
                )
            }),
    );
    all.extend((earlier.iter()).filter_map(|(_, _, words, reply)| {
        let reply = reply.clone()?;
        Some(entry(
            format!("Copy the answer to: {words}"),
            IconName::Copy,
            None,
            move |_, _, cx| copies(&reply, cx),
        ))
    }));
    all.extend((earlier.iter()).filter_map(|(_, turn, words, _)| {
        changed(model, turn, format!("Files changed after: {words}"))
    }));
    all.extend((earlier.iter()).filter_map(|(later, turn, words, _)| {
        undo(
            entity,
            model,
            turn,
            *later,
            format!("Undo back to before: {words}"),
        )
    }));
    all
}

/// A message by its first words. An agent may have written it, or what is quoted in it.
fn named(item: &Item) -> String {
    words_on_a_line(&peek_text(item, None).0, 90)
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
