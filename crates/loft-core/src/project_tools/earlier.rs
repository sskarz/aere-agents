// Added for Aere Agents.
//! What was said before a chat went on with another agent: that agent's
//! session doesn't have it, and is told only the most of it.

use super::{Core, Done, agent, nonce, said};
use crate::forks::harness_display;
use crate::handoff::without_held;
use aere_tools::Words;
use aere_tools::answer::Said;
use aere_tools::answer::earlier::{self as words, Chat};
use chrono::{Local, TimeZone as _};
use loft_protocol::{
    ErrorCode, ForkKind, HarnessId, Item, ItemBody, Thread, ThreadParent, Turn, TurnId,
};
use std::collections::{HashMap, HashSet};

/// Chats that one goes on from, one after the other.
const CHATS: usize = 10;
/// Of the newest messages.
const MESSAGES: usize = 2_000;
const BYTES: usize = 4 * 1_024 * 1_024;

/// Whether `me` goes on from what another agent began, in the same chat or
/// in the one it was made from.
pub(super) fn carries_on(me: &Thread) -> bool {
    let mut agents = me.harness_sessions.keys();
    agents.any(|agent| agent != me.harness.as_str())
        || (me.parent.as_ref()).is_some_and(|from| from.kind == ForkKind::Handoff)
}

/// What one agent did of a chat, until another went on with it.
struct Part {
    chat: Chat,
    said: Vec<Said>,
}

impl Core {
    pub(super) fn earlier_chat(
        &self,
        me: &Thread,
        query: &Words,
        before: Option<usize>,
        message: Option<usize>,
    ) -> Done {
        let parts = self.parts_before(me).map_err(super::trouble)?;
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
    fn parts_before(&self, me: &Thread) -> crate::CoreResult<Vec<Part>> {
        let read = |thread: &Thread| {
            self.with_store(|s| Ok((s.turns(&thread.id)?, s.items(&thread.id)?)))
                .map(|(turns, items)| (without_held(&turns, items), turns))
        };
        let mut all: Vec<Part> = Vec::new();
        let mut thread = me.clone();
        // Its own, but what its agent now was there for.
        let (mut items, turns) = read(&thread)?;
        let mut by = by_turn(turns);
        let last = items.iter().rposition(is_handoff);
        items.truncate(last.map_or(0, |at| at + 1));
        let mut seen = HashSet::from([thread.id.clone()]);
        loop {
            all.splice(0..0, parts_of(&thread, items, &by));
            // Of a fork that its agent has whole there is nothing to say.
            let goes_on = |kind| match kind {
                ForkKind::Handoff => true,
                ForkKind::Native => thread.id != me.id,
                ForkKind::Spawned => false,
            };
            let Some(from) = thread.parent.take().filter(|from| goes_on(from.kind)) else {
                break;
            };
            if seen.len() >= CHATS || !seen.insert(from.thread_id.clone()) {
                break;
            }
            let earlier = match self.load_thread(&from.thread_id) {
                Ok(earlier) if earlier.project_id == me.project_id => earlier,
                Ok(_) => break,
                Err(err) if err.code == ErrorCode::NotFound => break,
                Err(err) => return Err(err),
            };
            let (there, turns) = read(&earlier)?;
            items = until(there, &turns, &from, thread.created_at_ms);
            by = by_turn(turns);
            thread = earlier;
        }
        Ok(all)
    }
}

fn by_turn(turns: Vec<Turn>) -> HashMap<TurnId, HarnessId> {
    let turns = turns.into_iter();
    turns.filter_map(|t| Some((t.id, t.harness?))).collect()
}

fn is_handoff(item: &Item) -> bool {
    matches!(item.body, ItemBody::Handoff { .. })
}

/// What was there when a chat was made `from` this one, at `then`.
fn until(mut items: Vec<Item>, turns: &[Turn], from: &ThreadParent, then: i64) -> Vec<Item> {
    let last = turns
        .iter()
        .find(|turn| Some(&turn.id) == from.turn_id.as_ref());
    let Some(last) = last else {
        items.retain(|item| item.updated_at_ms <= then);
        return items;
    };
    let later: HashSet<_> = turns
        .iter()
        .filter(|turn| turn.ordinal > last.ordinal)
        .map(|turn| &turn.id)
        .collect();
    let is_later = |item: &Item| item.turn_id.as_ref().is_some_and(|id| later.contains(id));
    let end = items.iter().position(is_later).unwrap_or(items.len());
    items.truncate(end);
    items.retain(|item| item.turn_id.is_some() || item.updated_at_ms <= then);
    items
}

/// Each agent's.
fn parts_of(thread: &Thread, items: Vec<Item>, by: &HashMap<TurnId, HarnessId>) -> Vec<Part> {
    let mut parts = Vec::new();
    let mut items = items.into_iter().peekable();
    while items.peek().is_some() {
        let mut own = Vec::new();
        let mut harness = None;
        let mut until = 0;
        for item in items.by_ref() {
            if let ItemBody::Handoff { from_harness, .. } = item.body {
                harness = Some(from_harness);
                until = item.started_at_ms.unwrap_or(item.updated_at_ms);
                break;
            }
            until = item.updated_at_ms;
            own.push(item);
        }
        let of_turn = |item: &Item| by.get(item.turn_id.as_ref()?).cloned();
        let harness = harness
            .or_else(|| own.iter().rev().find_map(of_turn))
            .unwrap_or_else(|| thread.harness.clone());
        let said: Vec<_> = said(own, agent(&harness)).collect();
        let day = Local.timestamp_millis_opt(until).earliest();
        let chat = Chat {
            title: thread.title.clone(),
            agent: harness_display(&harness),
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
