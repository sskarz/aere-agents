//! One chat as the engine has it, and as a device sees it.

use std::collections::BTreeMap;

use aere_wire::{Chat, ChatState, Entry, Held, Id, MAX_ENTRIES};
use loft_protocol::{
    Delta, Event, Item, ItemBody, ItemStatus, NoticeLevel, QueuedMessage, RuntimeRequest, Snapshot,
    Thread, ThreadStatus, Turn, TurnStatus,
};
use uuid::Uuid;

use crate::asks::Waiting;
use crate::steps;
use crate::text::{agent_name, one_line};

/// More than a device is ever sent.
const MAX_ITEMS: usize = 1_000;
/// 2001-01-01 in milliseconds since 1970: what a turn's number counts from.
const REFERENCE_MS: i64 = 978_307_200_000;

pub(crate) const ASLEEP: &str = "Asleep \u{00B7} a message wakes it";

pub(crate) struct LiveChat {
    pub thread: Thread,
    seq: u64,
    turn: Option<Turn>,
    items: BTreeMap<u64, Item>,
    queue: Vec<QueuedMessage>,
    is_cut: bool,
}

impl LiveChat {
    /// Also the questions that are open in it. `None`: a snapshot of something else.
    pub fn new(snapshot: Snapshot) -> Option<(Self, Vec<RuntimeRequest>)> {
        let Snapshot::Thread {
            seq,
            thread,
            turns,
            items,
            requests,
            queue,
            older,
            outline: _,
        } = snapshot
        else {
            return None;
        };
        let mut chat = Self {
            thread,
            seq,
            turn: turns.into_iter().max_by_key(|turn| turn.ordinal),
            items: items.into_iter().map(|item| (item.ordinal, item)).collect(),
            queue,
            is_cut: older,
        };
        chat.trim();
        Some((chat, requests))
    }

    /// Returns whether it changed. What a snapshot had already is passed over.
    pub fn hear(&mut self, seq: u64, event: &Event) -> bool {
        if seq <= self.seq {
            return false;
        }
        self.seq = seq;
        match event {
            Event::ThreadUpdated { thread } => self.thread = thread.clone(),
            Event::TurnStarted { turn } | Event::TurnUpdated { turn } => {
                if self
                    .turn
                    .as_ref()
                    .is_some_and(|now| now.ordinal > turn.ordinal)
                {
                    return false;
                }
                self.turn = Some(turn.clone());
            }
            Event::ItemUpserted { item } => {
                self.items.insert(item.ordinal, item.clone());
                self.trim();
            }
            Event::QueueUpdated { queue, .. } => self.queue.clone_from(queue),
            _ => return false,
        }
        true
    }

    /// More of an answer that is coming in. `offset` counts bytes: what is here already isn't added again.
    pub fn grow(&mut self, delta: &Delta) -> bool {
        let Some(item) = self
            .items
            .values_mut()
            .rev()
            .find(|item| item.id == delta.item_id)
        else {
            return false;
        };
        let Some(text) = item.body.stream_text_mut(delta.channel) else {
            return false;
        };
        let known = text.len().checked_sub(delta.offset);
        // A gap: the whole item comes at its end.
        let Some(new) = known.and_then(|known| delta.text.get(known..)) else {
            return false;
        };
        text.push_str(new);
        !new.is_empty()
    }

    fn trim(&mut self) {
        while self.items.len() > MAX_ITEMS {
            self.items.pop_first();
            self.is_cut = true;
        }
    }

    fn running_turn(&self) -> Option<&Turn> {
        self.turn
            .as_ref()
            .filter(|turn| turn.status == TurnStatus::Running)
    }

    /// How full its agent's context is, 0 to 1.
    pub fn full(&self) -> Option<f64> {
        let context = self.turn.as_ref()?.context?;
        let window = context.window.filter(|window| *window > 0)?;
        Some((context.tokens as f64 / window as f64).clamp(0.0, 1.0))
    }

    pub fn wire(&self, project: Id, asks: &[Waiting], is_unseen: bool, now_ms: i64) -> Chat {
        let (entries, is_cut) = self.entries();
        Chat {
            id: wire_id(self.thread.id.as_str()),
            project,
            stream: String::new(),
            revision: 0,
            state: self.state(asks, is_unseen, now_ms),
            is_cut: self.is_cut || is_cut,
            entries,
            hidden: None,
            sizes: None,
        }
    }

    fn state(&self, asks: &[Waiting], is_unseen: bool, now_ms: i64) -> ChatState {
        let thread = &self.thread;
        let running = self.running_turn();
        let failure = self
            .turn
            .as_ref()
            .filter(|turn| {
                turn.status == TurnStatus::Failed && thread.status == ThreadStatus::Error
            })
            .map(|turn| turn.error.as_deref().unwrap_or("The agent stopped."));
        let (status, line) = if let Some(ask) = asks.first() {
            ("needsYou", format!("Needs you \u{00B7} {}", ask.words()))
        } else if running.is_some() {
            ("working", "Working\u{2026}".to_owned())
        } else if let Some(failure) = failure {
            ("failed", one_line(failure, 160))
        } else if thread.status == ThreadStatus::Archived {
            ("resting", "Resolved".to_owned())
        } else if thread.is_waiting() {
            ("waiting", "Working in the background\u{2026}".to_owned())
        } else {
            ("resting", ASLEEP.to_owned())
        };
        let ask = asks.first().map(|ask| {
            let item = ask
                .item()
                .and_then(|id| self.items.values().rev().find(|item| item.id == *id));
            ask.ask(item.and_then(steps::tool))
        });
        ChatState {
            title: title(thread),
            agent: thread.harness.to_string(),
            agent_name: agent_name(thread.harness.as_str()),
            is_coordinator: false,
            status: status.into(),
            line,
            turn_seconds: running.map(|turn| (now_ms - turn.started_at_ms).max(0) as f64 / 1_000.0),
            turn: running.map(|turn| turn.started_at_ms - REFERENCE_MS),
            waiting: self.queue.iter().map(|one| one.text.clone()).collect(),
            held: (!self.queue.is_empty()).then(|| {
                let held = |one: &QueuedMessage| {
                    Some(Held {
                        id: i64::try_from(one.id).ok()?,
                        has_more: (!one.attachments.is_empty()).then_some(true),
                        files: None,
                    })
                };
                self.queue.iter().map(held).collect()
            }),
            ask,
            asks_more: asks.len().saturating_sub(1) as i64,
            closed: None,
            is_unseen: is_unseen.then_some(true),
            went_well: self
                .turn
                .as_ref()
                .is_some_and(|turn| turn.status == TurnStatus::Completed)
                .then_some(true),
            folder: None,
            is_own_copy: thread.workspace.branch().map(|_| true),
            earlier: None,
            steps: self.to_do(),
        }
    }

    /// The agent's list as it said it last, only from the turn that runs or ran last.
    fn to_do(&self) -> Option<Vec<aere_wire::Step>> {
        let turn = self.turn.as_ref()?;
        self.items
            .values()
            .rev()
            .take_while(|item| item.turn_id.as_ref() == Some(&turn.id))
            .filter(|item| item.parent_id.is_none())
            .find_map(steps::to_do)
    }

    /// The newest ones, and whether there are more.
    fn entries(&self) -> (Vec<Entry>, bool) {
        // Each is one item, or steps one after the other. What an agent's own helpers do isn't shown.
        let mut lines: Vec<Vec<&Item>> = Vec::new();
        for item in self.items.values().filter(|item| item.parent_id.is_none()) {
            let is_step = steps::is_step(item);
            if !is_step && !is_shown(item) {
                continue;
            }
            match lines.last_mut() {
                Some(line) if is_step && steps::is_step(line[0]) => line.push(item),
                _ => lines.push(vec![item]),
            }
        }
        let older = lines.len().saturating_sub(MAX_ENTRIES);
        let entry = |line: &Vec<&Item>| match steps::is_step(line[0]) {
            true => steps::activity(place(line[0]), line),
            false => entry(line[0]),
        };
        (lines[older..].iter().map(entry).collect(), older > 0)
    }
}

/// An answer that ended with nothing in it isn't.
fn is_shown(item: &Item) -> bool {
    match &item.body {
        ItemBody::AssistantMessage { text } => {
            !text.is_empty() || item.status == ItemStatus::InProgress
        }
        _ => true,
    }
}

fn place(item: &Item) -> i64 {
    i64::try_from(item.ordinal).unwrap_or(i64::MAX)
}

fn entry(item: &Item) -> Entry {
    let new = |kind: &str, text: &str| Entry::new(place(item), kind, text);
    match &item.body {
        ItemBody::UserMessage { text, attachments } => {
            let mut entry = new("user", text);
            if !attachments.is_empty() {
                let names = attachments.iter().map(|file| one_line(&file.name, 200));
                entry.files = Some(names.collect());
            }
            entry
        }
        ItemBody::AssistantMessage { text } => {
            let mut entry = new("agent", text);
            entry.is_streaming = (item.status == ItemStatus::InProgress).then_some(true);
            entry
        }
        ItemBody::Notice { level, text } => {
            let mut entry = new("notice", text);
            entry.is_problem = (*level == NoticeLevel::Warning).then_some(true);
            entry
        }
        ItemBody::Error { text } => {
            let mut entry = new("notice", text);
            entry.is_problem = Some(true);
            entry
        }
        ItemBody::ContextSummary { .. } => new("notice", "Goes on from an earlier chat"),
        ItemBody::Handoff { to_harness, .. } => {
            let name = agent_name(to_harness.as_str());
            new("notice", &format!("{name} goes on from here"))
        }
        ItemBody::ToolCall { .. } | ItemBody::Reasoning { .. } => {
            steps::activity(place(item), &[item])
        }
    }
}

pub(crate) fn title(thread: &Thread) -> String {
    match one_line(&thread.title, 200) {
        title if title.is_empty() => "New chat".into(),
        title => title,
    }
}

/// The engine's ids are such numbers too. One that isn't stands for nothing a device could ask for.
pub(crate) fn wire_id(id: &str) -> Id {
    Uuid::parse_str(id).map_or(Id::NO_PROJECT, Id::from)
}

/// As the engine writes them, with small letters.
pub(crate) fn engine_id(id: Id) -> String {
    Uuid::from(id).to_string()
}
