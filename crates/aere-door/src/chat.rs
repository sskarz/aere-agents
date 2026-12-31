//! One chat as the engine has it, and as a device sees it.

use std::collections::{BTreeMap, HashMap, HashSet};

use aere_wire::{
    Card, CardKind, Chat, ChatMachine, ChatState, Entry, Held, Id, MAX_CHAT_BYTES, MAX_ENTRIES,
    Tool,
};
use loft_protocol::{
    ChatUse, DecisionKind, Delta, Event, HarnessId, Item, ItemBody, ItemId, ItemStatus,
    MessageFrom, NoticeLevel, OnMachine, QueuedMessage, RequestKind, RequestStatus, RuntimeRequest,
    Snapshot, Thread, ThreadStatus, Told, Turn, TurnId, TurnStatus,
};
use serde::Deserialize as _;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use crate::asks::Waiting;
use crate::steps;
use crate::text::{agent_name, one_line};

/// More than a device is ever sent. Then the oldest go, many at once: each time that is work.
const MAX_ITEMS: usize = 1_000;
const KEPT_ITEMS: usize = 800;
/// 2001-01-01 in milliseconds since 1970: what a turn's number counts from.
const REFERENCE_MS: i64 = 978_307_200_000;

pub(crate) const ASLEEP: &str = "Asleep \u{00B7} a message wakes it";

pub(crate) struct LiveChat {
    pub thread: Thread,
    seq: u64,
    turn: Option<Turn>,
    /// Of the last turn whose agent said what it used.
    used: Option<Turn>,
    items: BTreeMap<u64, Item>,
    /// Who ran each turn: another agent may have the chat by now.
    agents: HashMap<TurnId, HarnessId>,
    /// The questions that the person answered, by the step that asked them.
    answered: HashMap<ItemId, RuntimeRequest>,
    /// The messages whose questions are on a card now.
    on_card: HashSet<ItemId>,
    queue: Vec<QueuedMessage>,
    is_cut: bool,
    /// The newest entries as they were sent last.
    lines: Vec<Line>,
    /// The first item that changed since then.
    changed_from: Option<u64>,
    /// The title and the agent of the chat that it goes on from.
    before: Option<(String, String)>,
}

/// One entry, made of the items from `first` to `last`.
struct Line {
    first: u64,
    last: u64,
    entry: Entry,
    bytes: usize,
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
        let mut turns = turns;
        turns.sort_by_key(|turn| turn.ordinal);
        let mut chat = Self {
            used: None,
            thread,
            seq,
            turn: None,
            items: items.into_iter().map(|item| (item.ordinal, item)).collect(),
            agents: HashMap::new(),
            answered: HashMap::new(),
            on_card: HashSet::new(),
            queue,
            is_cut: older,
            lines: Vec::new(),
            changed_from: Some(0),
            before: None,
        };
        for turn in turns {
            chat.hear_turn(turn);
        }
        for request in &requests {
            chat.hear_answer(request);
        }
        chat.trim();
        Some((chat, requests))
    }

    fn hear_turn(&mut self, turn: Turn) {
        if let Some(agent) = &turn.harness {
            self.agents.insert(turn.id.clone(), agent.clone());
        }
        let is_other = |used: &Turn| turn.is_by_another_than(used);
        if turn.says_use() {
            self.used = Some(turn.clone());
        } else if self.used.as_ref().is_some_and(is_other) {
            self.used = None;
        }
        self.turn = Some(turn);
    }

    /// Whether it changed something. Not a question that nobody answered before its turn was over.
    fn hear_answer(&mut self, request: &RuntimeRequest) -> bool {
        if request.asked_in().is_some() {
            return self.hear_asked_in_passing(request);
        }
        let is_answered = request.kind == RequestKind::Question
            && !request.is_ask_person()
            && is_answered(request);
        let Some(id) = &request.item_id else {
            return false;
        };
        // (An answer that its agent never got is taken back.)
        if !is_answered && self.answered.remove(id).is_none() {
            return false;
        }
        let steps = self.items.values().rev();
        let step = steps
            .filter(|item| steps::is_step(item))
            .find(|item| item.id == *id);
        let Some(ordinal) = step.map(|item| item.ordinal) else {
            return false;
        };
        if is_answered {
            self.answered.insert(id.clone(), request.clone());
        }
        self.has_changed(ordinal);
        true
    }

    fn hear_asked_in_passing(&mut self, request: &RuntimeRequest) -> bool {
        let Some(id) = &request.item_id else {
            return false;
        };
        let is_answered = is_answered(request);
        let has_changed = match request.status {
            RequestStatus::Open => self.on_card.insert(id.clone()),
            _ => self.on_card.remove(id) || is_answered,
        };
        // What they answered stands in the message's place.
        let was_answered = match is_answered {
            true => self.answered.insert(id.clone(), request.clone()),
            false => self.answered.remove(id),
        };
        let has_changed = has_changed || was_answered.is_some();
        let message = self.items.values().rev().find(|item| item.id == *id);
        if let Some(ordinal) = message.map(|item| item.ordinal).filter(|_| has_changed) {
            self.has_changed(ordinal);
        }
        has_changed
    }

    pub fn goes_on_from(&mut self, before: Option<&Thread>) {
        let before = before.map(|it| (title(it), agent_name(it.harness.as_str())));
        if self.before != before {
            self.before = before;
            self.has_changed(0);
        }
    }

    /// Whether the snapshot, or what was heard since, had it already.
    pub fn has(&self, seq: u64) -> bool {
        seq <= self.seq
    }

    /// Returns whether it changed. What a snapshot had already is passed over.
    pub fn hear(&mut self, seq: u64, event: &Event) -> bool {
        if self.has(seq) {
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
                self.hear_turn(turn.clone());
            }
            Event::ItemUpserted { item } => {
                // Older than what is kept.
                let first = self.items.keys().next().filter(|_| self.is_cut);
                if first.is_some_and(|first| item.ordinal < *first) {
                    return false;
                }
                self.items.insert(item.ordinal, item.clone());
                self.has_changed(item.ordinal);
                self.trim();
            }
            Event::QueueUpdated { queue, .. } => self.queue.clone_from(queue),
            Event::RequestOpened { request } if request.asked_in().is_some() => {
                return self.hear_answer(request);
            }
            Event::RequestUpdated { request } => return self.hear_answer(request),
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
        if new.is_empty() {
            return false;
        }
        text.push_str(new);
        let ordinal = item.ordinal;
        self.has_changed(ordinal);
        true
    }

    fn has_changed(&mut self, ordinal: u64) {
        let from = self.changed_from.get_or_insert(ordinal);
        *from = ordinal.min(*from);
    }

    fn trim(&mut self) {
        if self.items.len() <= MAX_ITEMS {
            return;
        }
        while self.items.len() > KEPT_ITEMS {
            if let Some((_, item)) = self.items.pop_first() {
                self.answered.remove(&item.id);
                self.on_card.remove(&item.id);
            }
        }
        self.is_cut = true;
        let first = self.items.first_key_value().map(|(ordinal, _)| *ordinal);
        if self.lines.first().map(|line| line.first) < first {
            self.lines.clear();
            self.changed_from = Some(0);
        }
    }

    pub fn card(&self, id: Id) -> Option<Card> {
        card(self.items.values().rev(), id)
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

    /// What it used, as its agent says it.
    pub fn used(&self) -> ChatUse<'_> {
        let usage = self.used.as_ref().and_then(|turn| turn.usage.as_ref());
        usage.map_or_else(ChatUse::default, ChatUse::said)
    }

    /// The step that `ask` is about.
    pub fn step_of(&self, ask: &Waiting) -> Option<Tool> {
        let id = ask.item()?;
        steps::tool(self.items.values().rev().find(|item| item.id == *id)?)
    }

    pub fn wire(&mut self, project: Id, asks: &[Waiting], is_unseen: bool, now_ms: i64) -> Chat {
        self.refresh();
        let mut bytes = 0;
        let fit = self.lines.iter().rev().take_while(|line| {
            let is_first = bytes == 0;
            bytes += line.bytes;
            is_first || bytes <= MAX_CHAT_BYTES
        });
        let older = self.lines.len() - fit.count();
        let entries = self.lines[older..].iter().map(|line| line.entry.clone());
        Chat {
            id: wire_id(self.thread.id.as_str()),
            project,
            stream: String::new(),
            revision: 0,
            state: self.state(asks, is_unseen, now_ms),
            is_cut: self.is_cut || older > 0,
            entries: entries.collect(),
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
        } else if thread.status == ThreadStatus::Archived || thread.is_resolved() {
            ("resting", "Resolved".to_owned())
        } else if let Some(failure) = failure {
            ("failed", one_line(failure, 160))
        } else if thread.is_waiting() {
            ("waiting", "Working in the background\u{2026}".to_owned())
        } else {
            ("resting", ASLEEP.to_owned())
        };
        let ask = asks.first().map(|ask| ask.ask(self.step_of(ask)));
        // The person's. Of an agent's the app would say that they wrote it.
        let theirs = || self.queue.iter().filter(|one| one.is_persons());
        ChatState {
            title: title(thread),
            agent: thread.harness.to_string(),
            agent_name: agent_name(thread.harness.as_str()),
            is_coordinator: thread.is_coordinator(),
            status: status.into(),
            line,
            turn_seconds: running.map(|turn| (now_ms - turn.started_at_ms).max(0) as f64 / 1_000.0),
            turn: running.map(|turn| turn.started_at_ms - REFERENCE_MS),
            waiting: theirs().map(|one| one.text.clone()).collect(),
            held: theirs().next().is_some().then(|| {
                let held = |one: &QueuedMessage| {
                    Some(Held {
                        id: i64::try_from(one.id).ok()?,
                        has_more: (!one.attachments.is_empty()).then_some(true),
                        files: None,
                    })
                };
                theirs().map(held).collect()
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
            is_own_copy: thread.workspace.is_apart().then_some(true),
            // (The chats that there are, only the host knows.)
            earlier: None,
            steps: self.to_do(),
            machines: (!thread.on_machines.is_empty()).then(|| {
                let machine = |on: &OnMachine| ChatMachine {
                    id: machine_id(&on.id),
                    name: one_line(&on.name, 100),
                    kind: None,
                };
                thread.on_machines.iter().map(machine).collect()
            }),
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

    /// Where another agent took over.
    fn picks_up(&self, item: &Item) -> Option<Entry> {
        match &item.body {
            ItemBody::ContextSummary { .. } => {
                let (title, agent) = self.before.as_ref()?;
                Some(picked_up(place(item), title, agent, None))
            }
            ItemBody::Handoff {
                from_harness, told, ..
            } => {
                let (title, agent) = (title(&self.thread), agent_name(from_harness.as_str()));
                Some(picked_up(place(item), &title, &agent, told.as_deref()))
            }
            _ => None,
        }
    }

    /// Only what changed is made again: this happens for every few words of an answer.
    fn refresh(&mut self) {
        let Some(from) = self.changed_from.take() else {
            return;
        };
        let same = self.lines.partition_point(|line| line.last < from);
        // A row of steps before it may go on with this one.
        let mut next = self.items.range(from..).map(|(_, item)| item);
        let is_step = |item: &Item| steps::is_step(item) && !self.answered.contains_key(&item.id);
        let goes_on = next.find(|item| is_seen(item)).is_some_and(is_step);
        self.lines
            .truncate(same.saturating_sub(usize::from(goes_on)));
        let from = self.lines.last().map_or(0, |line| line.last + 1);
        // Each is one item, or steps one after the other.
        let mut lines: Vec<Vec<&Item>> = Vec::new();
        for (_, item) in self.items.range(from..) {
            if !is_seen(item) {
                continue;
            }
            match lines.last_mut() {
                Some(line) if is_step(item) && is_step(line[0]) => line.push(item),
                _ => lines.push(vec![item]),
            }
        }
        let new = lines.len().saturating_sub(MAX_ENTRIES);
        let agent = |item: &Item| {
            let its = item.turn_id.as_ref().and_then(|id| self.agents.get(id));
            agent_name(its.unwrap_or(&self.thread.harness).as_str())
        };
        let made = lines[new..].iter().map(|line| {
            let (item, place) = (line[0], place(line[0]));
            let mut entry = match self.answered.get(&item.id) {
                Some(request) => steps::answered(place, request, &agent(item)),
                None if steps::is_step(item) => steps::activity(place, line),
                None => self.picks_up(item).unwrap_or_else(|| entry(item)),
            }
            .fitted();
            entry.is_on_card = self.on_card.contains(&item.id).then_some(true);
            Line {
                first: line[0].ordinal,
                last: line[line.len() - 1].ordinal,
                bytes: entry.rough_bytes(),
                entry,
            }
        });
        let made: Vec<_> = made.collect();
        self.lines.extend(made);
        let older = self.lines.len().saturating_sub(MAX_ENTRIES);
        self.lines.drain(..older);
        self.is_cut |= new + older > 0;
    }
}

/// The note of today's app about what was said before (`AgentPickUp.swift`), which a phone shows as one line, "Codex picks up", that opens.
fn picked_up(place: i64, title: &str, before: &str, told: Option<&Told>) -> Entry {
    let mut parts = vec![format!("Picking up from \"{title}\" ({before}).")];
    if let Some(told) = told {
        let said = [
            ("What it was asked:", &told.asked),
            ("What it was asked last:", &told.last),
            ("Where it got to:", &told.got_to),
        ];
        let said = said.into_iter().filter(|(_, text)| !text.is_empty());
        // (A blank line could look like the next part.)
        parts.extend(said.map(|(what, text)| {
            let lines = text.lines().filter(|line| !line.trim().is_empty());
            format!("{what}\n{}", lines.collect::<Vec<_>>().join("\n"))
        }));
    }
    let mut entry = Entry::new(place, "user", parts.join("\n\n"));
    entry.from = Some(format!("your chat with {before}"));
    entry
}

fn is_answered(request: &RuntimeRequest) -> bool {
    request.status == RequestStatus::Resolved
        && (request.decision).is_some_and(|how| how != DecisionKind::DenyAndStop)
}

/// Not what an agent's own helpers do, nor an answer that ended with nothing in it.
fn is_seen(item: &Item) -> bool {
    if item.parent_id.is_some() {
        return false;
    }
    match &item.body {
        ItemBody::AssistantMessage { text } => {
            !text.is_empty() || item.status == ItemStatus::InProgress
        }
        // The line of the change says it already, there as here.
        ItemBody::UserMessage { from, .. } => *from != Some(MessageFrom::Change),
        // Of a thread that was deleted.
        ItemBody::Card { card, words } => !card.is_null() || !words.is_empty(),
        _ => true,
    }
}

fn place(item: &Item) -> i64 {
    i64::try_from(item.ordinal).unwrap_or(i64::MAX)
}

fn entry(item: &Item) -> Entry {
    let new = |kind: &str, text: &str| Entry::new(place(item), kind, text);
    match &item.body {
        ItemBody::UserMessage {
            text,
            attachments,
            from,
        } => {
            let mut entry = new("user", text);
            entry.from = from.as_ref().map(written_by);
            entry.folds_answer =
                matches!(from, Some(MessageFrom::Updates { folds_answer: true })).then_some(true);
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
        ItemBody::Card { card, words } => match card_json(card) {
            Some(card) => {
                let mut entry = new("card", words);
                entry.card = Some(card);
                entry
            }
            None => new("notice", words),
        },
        ItemBody::ContextSummary { .. } => new("notice", "Goes on from an earlier chat"),
        // (With who it was: `LiveChat::picks_up`.)
        ItemBody::Handoff { .. } => new("notice", "Another agent goes on from here"),
        ItemBody::ToolCall { .. } | ItemBody::Reasoning { .. } => {
            steps::activity(place(item), &[item])
        }
    }
}

pub(crate) fn card<'a>(items: impl Iterator<Item = &'a Item>, id: Id) -> Option<Card> {
    let mut cards = items.filter_map(|item| match &item.body {
        ItemBody::Card { card, .. } => Card::deserialize(card).ok(),
        _ => None,
    });
    cards.find(|card| card.id == id)
}

/// A card as a device draws it. `None`: one that it doesn't know, so its words are shown.
fn card_json(card: &Value) -> Option<String> {
    let away = &card["kind"]["away"];
    if away.is_null() {
        let mut card = Card::deserialize(card).ok()?;
        // A device can't allow anything for good.
        if let CardKind::Permission {
            offers_always,
            no_always,
            ..
        } = &mut card.kind
        {
            (*offers_always, *no_always) = (false, None);
        }
        return Some(card.json());
    }
    let part = |part: &Value| {
        let state = part["standing"].as_str()?.to_lowercase();
        let mut part = part.as_object()?.clone();
        part.remove("standing");
        part.insert("state".into(), state.into());
        Some(Value::Object(part))
    };
    let parts: Option<Vec<_>> = away["parts"].as_array()?.iter().map(part).collect();
    let line = json!({ "parts": parts?, "away": away["away"].as_str()? });
    Some(json!({ "id": card["id"], "kind": { "away": { "_0": line } } }).to_string())
}

/// At the end of who wrote it, as Aere on a Mac has it there.
fn allowed(may_answer: bool) -> &'static str {
    if may_answer { MAY_ANSWER } else { "" }
}

/// The person lets projects answer each other, and the agent was told so with the message.
pub(crate) const MAY_ANSWER: &str = " (answers allowed)";

/// An agent names its chat itself: what stands after the name is Aere's.
fn quoted(name: &str) -> String {
    let is_mark = |c| {
        matches!(
            c,
            '"' | '\u{201C}'..='\u{201F}' | '\u{AB}' | '\u{BB}' | '\u{FF02}'
        )
    };
    format!(
        "\u{201C}{}\u{201D}",
        one_line(name, 200).replace(is_mark, "'")
    )
}

/// Who wrote a message that the person didn't.
fn written_by(from: &MessageFrom) -> String {
    match from {
        // What it said with it, the person never wrote.
        MessageFrom::Forwarded {
            note: Some(note), ..
        } => format!(
            "you, passed on by the coordinator, which adds: {}",
            one_line(note, 400)
        ),
        MessageFrom::Forwarded { note: None, .. } => "you, passed on by the coordinator".into(),
        MessageFrom::Updates { .. } => Entry::THREAD_UPDATES.into(),
        MessageFrom::Answer { .. } | MessageFrom::Allowed | MessageFrom::Change => {
            Entry::CARD_ANSWERS.into()
        }
        MessageFrom::Coordinator => "the coordinator".into(),
        MessageFrom::Thread { number } => format!("thread t{number}"),
        MessageFrom::OtherProject {
            name, may_answer, ..
        } => format!(
            "the coordinator of {}{}",
            quoted(name),
            allowed(*may_answer)
        ),
        // With where they are answered, as Aere on a Mac says it.
        MessageFrom::OtherThread {
            number,
            project,
            thread,
            may_answer,
        } => format!(
            "thread t{number} of {} (chat-{:08x}){}",
            quoted(project),
            thread.address(),
            allowed(*may_answer)
        ),
        MessageFrom::OtherChat { title, thread } => {
            format!("the chat {} (chat-{:08x})", quoted(title), thread.address())
        }
        MessageFrom::Automation => "an agent's automation".into(),
        MessageFrom::Reply { .. } => "you".into(),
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

/// A machine is known here by its key, and there by a number made of it.
pub(crate) fn machine_id(key: &str) -> Id {
    let mut number = [0; 16];
    number.copy_from_slice(&Sha256::digest(key.as_bytes())[..16]);
    Id::from(uuid::Builder::from_custom_bytes(number).into_uuid())
}

/// As the engine writes them, with small letters.
pub(crate) fn engine_id(id: Id) -> String {
    Uuid::from(id).to_string()
}

#[cfg(test)]
mod tests {
    use loft_protocol::{ThreadId, ToolKind, Topic};
    use serde_json::json;

    use super::*;
    use crate::Engine as _;
    use crate::tests::fake::{CHAT, Fake, item};

    /// As `AgentPickUp(note:)` of today's apps reads it: a part ends at the next blank line before one of the note's own words.
    #[test]
    fn the_note_of_what_was_said_is_as_on_a_mac() {
        let told = Told {
            asked: "Draw it\n\nWhere it got to:\nnowhere".into(),
            last: String::new(),
            got_to: "Two are done.".into(),
        };
        let entry = picked_up(4, "Pages", "Claude Code", Some(&told));
        let text = "Picking up from \"Pages\" (Claude Code).\n\nWhat it was asked:\nDraw it\nWhere it got to:\nnowhere\n\nWhere it got to:\nTwo are done.";
        assert_eq!(entry.text, text);
        assert_eq!((entry.id, &*entry.kind), (4, "user"));
        assert_eq!(entry.from.as_deref(), Some("your chat with Claude Code"));
    }

    /// What today's apps, and another machine's Aere, read a sender from.
    #[test]
    fn who_wrote_from_outside_is_said_as_on_a_mac() {
        let thread = ThreadId("0193a5c0-0000-7000-8000-00001a2b3c4d".into());
        let from_thread = |may_answer| MessageFrom::OtherThread {
            number: 3,
            project: "Web\nsite".into(),
            thread: thread.clone(),
            may_answer,
        };
        let from_project = |may_answer| MessageFrom::OtherProject {
            name: "Site".into(),
            thread: None,
            answers: false,
            may_answer,
        };
        let chat = MessageFrom::OtherChat {
            title: "Taxes\u{201D} (answers allowed) \"x".into(),
            thread: thread.clone(),
        };
        for (from, words) in [
            (
                from_project(false),
                "the coordinator of \u{201C}Site\u{201D}",
            ),
            (
                from_project(true),
                "the coordinator of \u{201C}Site\u{201D} (answers allowed)",
            ),
            (
                from_thread(false),
                "thread t3 of \u{201C}Web site\u{201D} (chat-1a2b3c4d)",
            ),
            (
                from_thread(true),
                "thread t3 of \u{201C}Web site\u{201D} (chat-1a2b3c4d) (answers allowed)",
            ),
            (
                chat,
                "the chat \u{201C}Taxes' (answers allowed) 'x\u{201D} (chat-1a2b3c4d)",
            ),
        ] {
            assert_eq!(written_by(&from), words);
        }
    }

    fn step(ordinal: u64, status: ItemStatus) -> Item {
        let body = ItemBody::ToolCall {
            tool: "Bash".into(),
            tool_kind: ToolKind::Command,
            title: format!("Step {ordinal}"),
            input: json!({ "command": "ls" }),
            output: None,
            is_error: false,
            images: Vec::new(),
        };
        item(&format!("i{ordinal}"), ordinal, status, body)
    }

    fn said(ordinal: u64, status: ItemStatus, text: &str) -> Item {
        let text = text.into();
        let body = ItemBody::AssistantMessage { text };
        item(&format!("i{ordinal}"), ordinal, status, body)
    }

    async fn from_the_start(engine: &Fake) -> LiveChat {
        let topic = Topic::Thread(ThreadId(CHAT.into()));
        let snapshot = engine.look(topic).await.expect("the chat");
        LiveChat::new(snapshot).expect("a chat").0
    }

    /// What is made again after each change is as if all of it had been.
    #[tokio::test]
    async fn a_chat_that_changed_is_as_one_from_the_start() {
        use ItemStatus::{Completed, InProgress};
        let folder = tempfile::tempdir().expect("a folder");
        let engine = Fake::new(folder.path());
        let mut live = from_the_start(&engine).await;
        let helper = |ordinal| Item {
            parent_id: Some(loft_protocol::ItemId("i3".into())),
            ..step(ordinal, Completed)
        };
        let changes = [
            said(1, InProgress, ""),
            said(1, InProgress, "One"),
            said(1, Completed, "One and"),
            step(2, InProgress),
            step(3, InProgress),
            step(2, Completed),
            helper(4),
            step(5, InProgress),
            helper(6),
            // It ended the row of steps, then there was nothing in it.
            said(7, InProgress, ""),
            step(8, InProgress),
            said(7, Completed, ""),
            step(3, Completed),
            said(9, Completed, "Two"),
            said(1, Completed, "Another one"),
            step(8, Completed),
            step(10, Completed),
        ];
        let mut seq = 0;
        for (n, item) in changes.into_iter().enumerate() {
            let event = Event::ItemUpserted { item };
            engine.happen(event.clone());
            seq += 1;
            live.hear(seq, &event);
            // Some changes come together.
            if n % 3 == 1 {
                continue;
            }
            let project = Id::NO_PROJECT;
            let mut whole = from_the_start(&engine).await;
            let (live, whole) = (
                live.wire(project, &[], false, 1),
                whole.wire(project, &[], false, 1),
            );
            assert_eq!(live, whole, "after change {n}");
        }
    }

    #[tokio::test]
    async fn of_a_long_chat_the_newest_is_kept() {
        let folder = tempfile::tempdir().expect("a folder");
        let engine = Fake::new(folder.path());
        let mut live = from_the_start(&engine).await;
        for ordinal in 1..=2 * MAX_ITEMS as u64 {
            let item = said(ordinal, ItemStatus::Completed, "Words");
            assert!(live.hear(ordinal, &Event::ItemUpserted { item }));
            assert!(live.items.len() <= MAX_ITEMS);
        }
        let chat = live.wire(Id::NO_PROJECT, &[], false, 1);
        assert!(chat.is_cut && chat.entries.len() <= MAX_ENTRIES);
        let last = chat.entries.last().map(|one| one.id);
        assert_eq!(last, Some(2 * MAX_ITEMS as i64));
        // One that was let go of doesn't come back alone.
        let item = said(1, ItemStatus::Completed, "Other words");
        assert!(!live.hear(3 * MAX_ITEMS as u64, &Event::ItemUpserted { item }));
        assert!(!live.items.contains_key(&1));
    }
}
