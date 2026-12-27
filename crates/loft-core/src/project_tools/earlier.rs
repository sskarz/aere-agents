// Added for Aere Agents.
//! What was said before a chat went on with another agent: that agent's
//! session doesn't have it, and is told only the most of it.

use super::{Core, Done, agent, nonce, said};
use crate::CoreResult;
use crate::forks::harness_display;
use crate::handoff::without_held;
use crate::worktrees::blocking;
use aere_tools::Words;
use aere_tools::answer::Said;
use aere_tools::answer::earlier::{self as words, Chat};
use chrono::{Local, TimeZone as _};
use loft_protocol::{
    ErrorCode, ForkKind, HarnessId, Item, ItemBody, Thread, ThreadParent, Turn, TurnId, TurnStatus,
};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Chats that one goes on from, one after the other.
const CHATS: usize = 10;
/// Of the newest messages.
const MESSAGES: usize = 2_000;
const BYTES: usize = 4 * 1_024 * 1_024;

/// What one agent did of a chat, until another went on with it.
struct Part {
    chat: Chat,
    said: Vec<Said>,
}

impl Core {
    /// Whether `me` goes on from what another agent began, in the same chat
    /// or in those it was made from.
    pub(super) fn carries_on(&self, me: &Thread) -> bool {
        let mut thread = me.clone();
        for _ in 0..CHATS {
            let mut agents = thread.harness_sessions.keys();
            if agents.any(|agent| agent != me.harness.as_str()) {
                return true;
            }
            match thread.parent {
                Some(from) if from.kind == ForkKind::Handoff => return true,
                Some(from) if from.kind == ForkKind::Native => {
                    match self.load_thread(&from.thread_id) {
                        Ok(earlier) if earlier.project_id == me.project_id => thread = earlier,
                        _ => return false,
                    }
                }
                _ => return false,
            }
        }
        false
    }

    pub(super) async fn earlier_chat(
        self: &Arc<Self>,
        me: Thread,
        query: &Words,
        before: Option<usize>,
        message: Option<usize>,
    ) -> Done {
        // It can be much: for one agent at a time.
        let one = self.earlier.lock().await;
        let core = self.clone();
        let read = move || {
            core.parts_before(&me)
                .map_err(|err| anyhow::anyhow!(err.message))
        };
        let parts = blocking(read).await.map_err(super::trouble)?;
        drop(one);
        let (chats, said) = trimmed(parts);
        if said.is_empty() {
            return Err(words::gone());
        }
        Ok(match message {
            Some(number) => words::message(&said, number, nonce()),
            None if query.is_empty() => words::page(&chats, &said, before, nonce()),
            None => words::find(&said, query, before, nonce()),
        })
    }

    /// The oldest first.
    fn parts_before(&self, me: &Thread) -> CoreResult<Vec<Part>> {
        let read = |thread: &Thread| {
            self.with_store(|s| Ok((s.turns(&thread.id)?, s.told_items(&thread.id)?)))
                .map(|(turns, items)| (without_held(&turns, items), turns))
        };
        let mut all: Vec<Part> = Vec::new();
        let mut thread = me.clone();
        let (mut items, mut turns) = read(&thread)?;
        let mut seen = HashSet::from([thread.id.clone()]);
        // What the agent did last it has in its own session.
        let mut has_last = true;
        loop {
            let mut by = whose(&items, &turns, &thread);
            if has_last {
                let its = by.iter().rev().take_while(|agent| **agent == me.harness);
                let end = by.len() - its.count();
                by.truncate(end);
                has_last = end == 0;
            }
            // The person had it forgotten, with all before it.
            let start = after_clear(&items, &turns);
            items.truncate(by.len());
            items.drain(..start.unwrap_or(0).min(by.len()));
            by.drain(..by.len() - items.len());
            all.splice(0..0, parts_of(&thread, items, by));
            if start.is_some() {
                break;
            }
            let Some(from) = thread.parent.take() else {
                break;
            };
            match from.kind {
                // Its agent has the other's session.
                ForkKind::Native => {}
                ForkKind::Handoff => has_last = false,
                ForkKind::Spawned => break,
            }
            if seen.len() >= CHATS || !seen.insert(from.thread_id.clone()) {
                break;
            }
            let earlier = match self.load_thread(&from.thread_id) {
                Ok(earlier) if earlier.project_id == me.project_id => earlier,
                Ok(_) => break,
                Err(err) if err.code == ErrorCode::NotFound => break,
                Err(err) => return Err(err),
            };
            let there = read(&earlier)?;
            turns = there.1;
            items = until(there.0, &turns, &from, thread.created_at_ms);
            thread = earlier;
        }
        Ok(all)
    }
}

/// The agent that was there for each of the `items`.
fn whose(items: &[Item], turns: &[Turn], thread: &Thread) -> Vec<HarnessId> {
    let by: HashMap<&TurnId, &HarnessId> = turns
        .iter()
        .filter_map(|turn| Some((&turn.id, turn.harness.as_ref()?)))
        .collect();
    let mut whose: Vec<Option<&HarnessId>> = Vec::with_capacity(items.len());
    let mut last = None;
    for item in items {
        if let ItemBody::Handoff { from_harness, .. } = &item.body {
            for one in whose.iter_mut().rev().take_while(|one| one.is_none()) {
                *one = Some(from_harness);
            }
            last = None;
        }
        let its = item.turn_id.as_ref().and_then(|id| by.get(id)).copied();
        last = its.or(last);
        whose.push(last);
    }
    // (What stands before a turn goes with it.)
    let mut next = &thread.harness;
    for one in whose.iter_mut().rev() {
        next = one.unwrap_or(next);
        *one = Some(next);
    }
    whose.into_iter().flatten().cloned().collect()
}

/// Where it goes on after the person's last `/clear`.
fn after_clear(items: &[Item], turns: &[Turn]) -> Option<usize> {
    let cleared = |id: &TurnId| {
        let mut turns = turns.iter();
        turns.any(|turn| turn.id == *id && turn.status == TurnStatus::Completed)
    };
    let is_clear = |item: &Item| match &item.body {
        ItemBody::UserMessage {
            text, from: None, ..
        } if text.split_whitespace().next() == Some("/clear") => item.turn_id.clone(),
        _ => None,
    };
    let last = items.iter().rev().filter_map(is_clear).find(cleared)?;
    let of_it = |item: &Item| item.turn_id.as_ref() == Some(&last);
    Some(items.iter().rposition(of_it)? + 1)
}

/// What was there when a chat was made `from` this one, at `then`.
fn until(mut items: Vec<Item>, turns: &[Turn], from: &ThreadParent, then: i64) -> Vec<Item> {
    let last = turns
        .iter()
        .find(|turn| Some(&turn.id) == from.turn_id.as_ref());
    if let Some(last) = last {
        let later: HashSet<_> = turns
            .iter()
            .filter(|turn| turn.ordinal > last.ordinal)
            .map(|turn| &turn.id)
            .collect();
        let is_later = |item: &Item| item.turn_id.as_ref().is_some_and(|id| later.contains(id));
        let end = items.iter().position(is_later).unwrap_or(items.len());
        items.truncate(end);
    }
    items.retain(|item| item.started_at_ms.unwrap_or(item.updated_at_ms) <= then);
    items
}

/// Each agent's. `by`: whose each of the `items` is.
fn parts_of(thread: &Thread, items: Vec<Item>, by: Vec<HarnessId>) -> Vec<Part> {
    let mut parts: Vec<Part> = Vec::new();
    let mut items = items.into_iter();
    for its in by.chunk_by(|a, b| a == b) {
        let own: Vec<_> = items.by_ref().take(its.len()).collect();
        let until = own.last().map_or(0, |item| item.updated_at_ms);
        let day = Local.timestamp_millis_opt(until).earliest();
        let said: Vec<_> = said(own, agent(&its[0])).collect();
        let chat = Chat {
            title: thread.title.clone(),
            agent: harness_display(&its[0]),
            until: day.map_or_else(String::new, |day| day.format("%Y-%m-%d").to_string()),
            messages: said.len(),
        };
        parts.push(Part { chat, said });
    }
    parts
}

/// The newest messages that there is room for.
fn trimmed(mut parts: Vec<Part>) -> (Vec<Chat>, Vec<Said>) {
    let mut left = (MESSAGES, BYTES);
    for part in parts.iter_mut().rev() {
        let fits = part.said.iter().rev().take_while(|one| {
            let is_room = left.0 > 0 && one.text().len() <= left.1;
            left = if is_room {
                (left.0 - 1, left.1 - one.text().len())
            } else {
                (0, 0)
            };
            is_room
        });
        let fits = fits.count();
        part.said.drain(..part.said.len() - fits);
        part.chat.messages = fits;
    }
    let (chats, said): (Vec<_>, Vec<_>) = parts.into_iter().map(|p| (p.chat, p.said)).unzip();
    (chats, said.into_iter().flatten().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(texts: &[&str]) -> Part {
        let said = texts.iter().map(|text| Said::Did((*text).to_owned()));
        Part {
            chat: Chat {
                title: String::new(),
                agent: String::new(),
                until: String::new(),
                messages: texts.len(),
            },
            said: said.collect(),
        }
    }

    #[test]
    fn the_oldest_go_when_there_are_too_many() {
        let long = "x".repeat(BYTES / 2);
        let (chats, said) = trimmed(vec![
            part(&["one", "two"]),
            part(&["three", &long, "four", &long]),
            part(&["five"]),
        ]);
        let left: Vec<_> = chats.iter().map(|chat| chat.messages).collect();
        assert_eq!(left, [0, 2, 1]);
        let left: Vec<_> = said.iter().map(|one| one.text().len()).collect();
        assert_eq!(left, [4, long.len(), 4]);

        let many = vec!["x"; MESSAGES];
        let (chats, said) = trimmed(vec![part(&["one"]), part(&many), part(&["two"])]);
        let left: Vec<_> = chats.iter().map(|chat| chat.messages).collect();
        assert_eq!(left, [0, MESSAGES - 1, 1]);
        assert_eq!(said.len(), MESSAGES);
    }
}
