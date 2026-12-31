//! A chat of another machine's, told to this machine's app the way it hears of its own: first all of it, then what changes.
//!
//! What comes from there never names anything here. Its entries become items with ids of this file's making, and no path of theirs stands where
//! the app would look for a file.

use aere_wire::{Activity, Chat, Entry, FileChange, Tool};
use loft_protocol::{
    AttachmentRef, Delta, DeltaChannel, Event, EventEnvelope, HarnessId, Item, ItemBody, ItemId,
    ItemStatus, MachineChatState, MessageFrom, NoticeLevel, OnMachine, ProjectId, Snapshot, Thread,
    ThreadId, ThreadStatus, ToolKind, Turn, TurnId, TurnStatus,
};
use serde_json::{Value, json};

use crate::text::{one_line, visible};
use std::collections::BTreeMap;

/// Items of one entry have their numbers in between.
const ROOM: u64 = 1 << 20;
/// More than any machine of ours sends.
const MAX_ENTRIES: usize = 4 * aere_wire::MAX_ENTRIES;
/// Of all entries together: a step is one of its own.
const MAX_ITEMS: usize = 10_000;
const MAX_WAITING: usize = 50;
const MAX_ON_MACHINES: usize = 20;
/// No path begins with it, so nothing joined to it is a file here.
const NOWHERE: &str = "there:";

/// What the app is told.
#[derive(Clone, Debug, PartialEq)]
pub enum Told {
    Snapshot(Snapshot),
    Event(EventEnvelope),
    Delta(Delta),
}

/// For one window that shows the chat.
pub(crate) struct Mirror {
    id: ThreadId,
    /// What the machine is called.
    name: String,
    seq: u64,
    /// The number of its first item, another with each whole telling.
    next: u64,
    shown: Option<Shown>,
    /// When what is going on now was first heard of, by its number.
    began: BTreeMap<u64, i64>,
    state: Option<MachineChatState>,
}

struct Shown {
    chat: Chat,
    /// The number each entry begins with.
    places: Vec<u64>,
    thread: Thread,
    turn: Option<Turn>,
}

impl Mirror {
    pub fn new(machine: &str, name: &str, chat: aere_wire::Id) -> Self {
        Self {
            id: ThreadId::there(machine, &chat.to_string()),
            name: name.to_owned(),
            seq: 0,
            next: ROOM,
            shown: None,
            began: BTreeMap::new(),
            state: None,
        }
    }

    /// `None`: it is gone there.
    pub fn tell(&mut self, chat: Option<&Chat>, now_ms: i64) -> Vec<Told> {
        let mut told = Vec::new();
        let state = chat.map_or_else(
            || MachineChatState {
                is_gone: true,
                ..self.state.clone().unwrap_or_default()
            },
            around,
        );
        match (chat, self.shown.take()) {
            (Some(chat), Some(shown)) => self.tell_change(shown, chat, now_ms, &mut told),
            (Some(chat), None) => self.tell_all(chat, now_ms, &mut told),
            // Nothing works in it any more, and nothing of it stays.
            (None, Some(shown)) => {
                self.seq += 1;
                let thread = Thread {
                    status: ThreadStatus::Idle,
                    ..shown.thread
                };
                told.push(self.whole(thread, None, Vec::new()));
            }
            (None, None) => {}
        }
        if self.state.as_ref() != Some(&state) {
            told.push(Told::Snapshot(Snapshot::MachineChat {
                thread_id: self.id.clone(),
                state: state.clone(),
            }));
            self.state = Some(state);
        }
        told
    }

    fn tell_all(&mut self, chat: &Chat, now_ms: i64, told: &mut Vec<Told>) {
        let mut chat = chat.clone();
        let older = chat.entries.len() - told_at_once(&chat);
        chat.entries.drain(..older);
        // (The number before the first one's is nobody's.)
        let is_cut = chat.is_cut || older > 0;
        let note = is_cut.then(|| self.note(self.next - 1));
        let places = self.places(chat.entries.len());
        self.seq += 1;
        let shown = Shown {
            thread: self.thread(&chat, now_ms),
            turn: self.turn(&chat, None, now_ms),
            chat,
            places,
        };
        self.look_whats_going(&shown, now_ms);
        let items = (0..shown.chat.entries.len()).flat_map(|at| self.items(&shown, at));
        let items = note.into_iter().chain(items).collect();
        told.push(self.whole(shown.thread.clone(), shown.turn.clone(), items));
        self.shown = Some(shown);
    }

    fn whole(&self, thread: Thread, turn: Option<Turn>, items: Vec<Item>) -> Told {
        Told::Snapshot(Snapshot::Thread {
            seq: self.seq,
            thread,
            turns: turn.into_iter().collect(),
            items,
            requests: Vec::new(),
            queue: Vec::new(),
            older: false,
            outline: Vec::new(),
        })
    }

    /// Over a chat that is told from its middle on.
    fn note(&self, ordinal: u64) -> Item {
        Item {
            id: self.item_id(ordinal),
            thread_id: self.id.clone(),
            turn_id: None,
            ordinal,
            status: ItemStatus::Completed,
            body: ItemBody::Notice {
                level: NoticeLevel::Info,
                text: format!("Earlier messages are on {}.", self.name),
            },
            updated_at_ms: 0,
            parent_id: None,
            started_at_ms: Some(0),
        }
    }

    /// Nobody says when a step began: it is when it was first heard of.
    fn look_whats_going(&mut self, shown: &Shown, now_ms: i64) {
        let mut began = BTreeMap::new();
        for at in first_of_turn(&shown.chat)..shown.chat.entries.len() {
            for after in going(&shown.chat.entries[at]) {
                let ordinal = shown.places[at] + after;
                let before = self.began.get(&ordinal).copied();
                began.insert(ordinal, before.unwrap_or(now_ms));
            }
        }
        self.began = began;
    }

    fn places(&mut self, count: usize) -> Vec<u64> {
        let first = self.next;
        self.next += count as u64 * ROOM;
        (0..count as u64).map(|n| first + n * ROOM).collect()
    }

    fn tell_change(&mut self, mut old: Shown, whole: &Chat, now_ms: i64, told: &mut Vec<Told>) {
        // Of a chat that is told from its middle on, what comes later belongs to that part.
        let first = old.chat.entries.first().map(|entry| entry.id);
        let at = whole.entries.iter().position(|it| Some(it.id) == first);
        let part = at.filter(|at| *at > 0).map(|at| {
            let mut part = whole.clone();
            part.entries.drain(..at);
            part
        });
        let chat = part.as_ref().unwrap_or(whole);
        let Some(change) = old.chat.change(chat) else {
            self.shown = Some(old);
            return;
        };
        let dropped = usize::try_from(change.dropped.unwrap_or(0)).unwrap_or(0);
        let from = usize::try_from(change.from.unwrap_or(0)).unwrap_or(0);
        let same_until = match &change.entries {
            Some(_) => from,
            None => old.chat.entries.len() - dropped,
        };
        // An entry that went, or became another one, can only be told with all the others. (Those that went from the front may stay.)
        let is_told_whole = dropped >= old.chat.entries.len() && dropped > 0
            || (chat.entries.len() < old.chat.entries.len() - dropped)
            || old.chat.entries[dropped..]
                .iter()
                .zip(&chat.entries)
                .any(|(a, b)| a.id != b.id || a.kind != b.kind)
            || items_in(chat) > 2 * MAX_ITEMS;
        if is_told_whole {
            return self.tell_all(whole, now_ms, told);
        }
        old.places.drain(..dropped);
        old.chat.entries.drain(..dropped);
        let more = self.places(chat.entries.len() - old.places.len());
        let new = Shown {
            thread: self.thread(chat, old.thread.updated_at_ms),
            turn: self.turn(chat, old.turn.as_ref(), now_ms),
            chat: chat.clone(),
            places: old.places.iter().copied().chain(more).collect(),
        };
        self.look_whats_going(&new, now_ms);
        let began = |shown: &Shown| shown.turn.as_ref().map(|turn| turn.id.clone());
        let is_other_turn = began(&old) != began(&new);
        if new.thread != old.thread {
            self.event(
                Event::ThreadUpdated {
                    thread: new.thread.clone(),
                },
                now_ms,
                told,
            );
        }
        if is_other_turn {
            // Before its items: until those are said again without it, they are the finished work of a turn that is over.
            if let Some(turn) = &new.turn {
                self.event(Event::TurnStarted { turn: turn.clone() }, now_ms, told);
            }
        }
        if let Some(grew) = &change.grew
            && !is_other_turn
            && let Some(at) = new.chat.entries.len().checked_sub(1)
            && new.chat.entries[at].kind == "agent"
        {
            let text = &old.chat.entries[at].text;
            told.push(Told::Delta(Delta {
                thread_id: self.id.clone(),
                item_id: self.item_id(new.places[at]),
                channel: DeltaChannel::Text,
                offset: text.len(),
                text: grew.clone(),
            }));
            self.shown = Some(new);
            return;
        }
        // Which items belong to the turn may have changed further up.
        let first = match is_other_turn || first_of_turn(&old.chat) != first_of_turn(&new.chat) {
            true => first_of_turn(&old.chat).min(first_of_turn(&new.chat)),
            false => same_until,
        };
        let mut items = Vec::new();
        for at in first.min(same_until)..new.chat.entries.len() {
            let now = self.items(&new, at);
            let was = match old.chat.entries.get(at) {
                Some(_) => self.items(&old, at),
                None => Vec::new(),
            };
            // The oldest steps of many may go. No other item does.
            let oldest = now.first().map(|item| item.ordinal);
            let went = |item: &Item| {
                let is_newer = oldest.is_none_or(|oldest| item.ordinal > oldest);
                is_newer && !now.iter().any(|one| one.id == item.id)
            };
            if was.iter().any(went) {
                told.clear();
                return self.tell_all(whole, now_ms, told);
            }
            items.extend(now.into_iter().filter(|item| {
                let is_as_before = |one: &Item| one.id == item.id && one == item;
                !was.iter().any(is_as_before)
            }));
        }
        for item in items {
            self.event(Event::ItemUpserted { item }, now_ms, told);
        }
        if is_other_turn && let Some(mut over) = old.turn.take() {
            over.status = TurnStatus::Completed;
            over.ended_at_ms = Some(now_ms);
            self.event(Event::TurnUpdated { turn: over }, now_ms, told);
        }
        self.shown = Some(new);
    }

    fn event(&mut self, event: Event, now_ms: i64, told: &mut Vec<Told>) {
        self.seq += 1;
        told.push(Told::Event(EventEnvelope {
            seq: self.seq,
            at_ms: now_ms,
            event,
        }));
    }

    fn item_id(&self, ordinal: u64) -> ItemId {
        ItemId(format!("{}:{ordinal}", self.id))
    }

    fn thread(&self, chat: &Chat, now_ms: i64) -> Thread {
        let state = &chat.state;
        let status = match state.status.as_str() {
            "working" | "starting" => "running",
            "needsYou" => "waiting_approval",
            "failed" => "error",
            _ => "idle",
        };
        let machine = self.id.is_there().map_or("", |(machine, _)| machine);
        let role = state
            .is_coordinator
            .then(|| json!({ "kind": "coordinator" }));
        // As it is written: what a thread here has besides isn't known of one there.
        let thread = json!({
            "id": self.id, "project_id": ProjectId(format!("{NOWHERE}{machine}:{}", chat.project)),
            "title": one_line(&state.title, 200), "harness": HarnessId(one_line(&state.agent, 60)),
            "cwd": NOWHERE, "model": null, "permission_mode": null, "native_session_id": null,
            "status": status, "created_at_ms": now_ms, "updated_at_ms": now_ms, "role": role,
        });
        serde_json::from_value(thread).expect("a thread with all it needs")
    }

    /// The one that runs. Each machine has its own clock, so when it began is worked out once, from how long it has taken.
    fn turn(&self, chat: &Chat, before: Option<&Turn>, now_ms: i64) -> Option<Turn> {
        let seconds = chat.state.turn_seconds.filter(|it| it.is_finite())?;
        let id = TurnId(format!("{}:{}", self.id, chat.state.turn.unwrap_or(0)));
        if let Some(before) = before.filter(|before| before.id == id) {
            return Some(before.clone());
        }
        let took_ms = (seconds.clamp(0.0, 1e8) * 1_000.0) as i64;
        let turn = json!({
            "id": id, "thread_id": self.id, "ordinal": 0, "status": "running",
            "started_at_ms": now_ms - took_ms, "ended_at_ms": null, "usage": null, "error": null,
        });
        Some(serde_json::from_value(turn).expect("a turn with all it needs"))
    }

    fn items(&self, shown: &Shown, at: usize) -> Vec<Item> {
        let (entry, place) = (&shown.chat.entries[at], shown.places[at]);
        let is_of_turn = at >= first_of_turn(&shown.chat);
        let turn = shown.turn.as_ref().filter(|_| is_of_turn);
        // (Of one that is over it is known at most how long it took.)
        let times = |ordinal: u64, is_going: bool, seconds: i64| match is_going {
            true => {
                let began = self.began.get(&ordinal).copied();
                (began, began.unwrap_or(0))
            }
            false => (Some(0), seconds.clamp(0, 1_000_000) * 1_000),
        };
        let item = |after: u64, is_going: bool, seconds: i64, body: ItemBody| Item {
            id: self.item_id(place + after),
            thread_id: self.id.clone(),
            turn_id: turn.map(|turn| turn.id.clone()),
            ordinal: place + after,
            status: match (&body, is_going) {
                (_, true) => ItemStatus::InProgress,
                (ItemBody::ToolCall { is_error: true, .. }, _) => ItemStatus::Failed,
                _ => ItemStatus::Completed,
            },
            body,
            started_at_ms: times(place + after, is_going, seconds).0,
            updated_at_ms: times(place + after, is_going, seconds).1,
            parent_id: None,
        };
        if entry.is_on_card == Some(true) {
            return Vec::new();
        }
        if let Some(activity) = &entry.activity
            && entry.kind == "activity"
        {
            return steps(activity, item);
        }
        let is_streaming = entry.is_streaming == Some(true);
        vec![item(0, is_streaming, 0, body(entry))]
    }
}

fn items_in(chat: &Chat) -> usize {
    let count = |entry: &Entry| 1 + entry.activity.as_ref().map_or(0, |it| it.tools.len());
    chat.entries.iter().map(count).sum()
}

/// So many of its newest entries.
fn told_at_once(chat: &Chat) -> usize {
    let mut items = 0;
    let fits = |entry: &&Entry| {
        items += 1 + entry.activity.as_ref().map_or(0, |it| it.tools.len());
        items <= MAX_ITEMS
    };
    let newest = chat.entries.iter().rev().take(MAX_ENTRIES);
    newest.take_while(fits).count()
}

/// No deeper than a card of Aere's: around it comes more, and what is too deep nobody can read.
fn is_flat(value: &Value, room: usize) -> bool {
    match value {
        Value::Array(all) => room > 0 && all.iter().all(|one| is_flat(one, room - 1)),
        Value::Object(all) => room > 0 && all.values().all(|one| is_flat(one, room - 1)),
        _ => true,
    }
}

/// The entries from here on are what the turn that runs is about.
fn first_of_turn(chat: &Chat) -> usize {
    let is_asked = |entry: &Entry| entry.kind == "user";
    chat.entries.iter().rposition(is_asked).unwrap_or(0)
}

fn body(entry: &Entry) -> ItemBody {
    let text = entry.text.clone();
    let notice = |text: String| ItemBody::Notice {
        level: match entry.is_problem {
            Some(true) => NoticeLevel::Warning,
            _ => NoticeLevel::Info,
        },
        text: visible(&text),
    };
    match entry.kind.as_str() {
        "agent" => ItemBody::AssistantMessage { text },
        "user" => {
            let names = entry.context.iter().chain(entry.files.iter().flatten());
            let file = |name: &String| AttachmentRef {
                name: one_line(name, 200),
                mime: String::new(),
                path: String::new(),
            };
            ItemBody::UserMessage {
                text,
                attachments: names.take(aere_wire::MAX_MEDIA).map(file).collect(),
                from: entry.from.as_deref().map(|from| match written_by(from) {
                    MessageFrom::Updates { .. } => MessageFrom::Updates {
                        folds_answer: entry.folds_answer == Some(true),
                    },
                    from => from,
                }),
            }
        }
        "card" => {
            let card = entry.card.as_deref().map(serde_json::from_str::<Value>);
            match card {
                Some(Ok(card)) if card.is_object() && is_flat(&card, 24) => {
                    ItemBody::Card { card, words: text }
                }
                _ => notice(text),
            }
        }
        _ => notice(text),
    }
}

/// As Aere on a Mac says it, and as the engine does (`chat::written_by`).
fn written_by(from: &str) -> MessageFrom {
    const PASSED_ON: &str = "you, passed on by the coordinator";
    const YOUR_QUESTION: &str = "Aere \u{00B7} your question";
    let number = |from: &str| from.strip_prefix("thread t")?.parse().ok();
    if let Some(note) = from.strip_prefix(PASSED_ON) {
        let note = note.strip_prefix(", which adds: ");
        return MessageFrom::Forwarded {
            note: note.map(str::to_owned),
            also_in: Vec::new(),
        };
    }
    if let Some(number) = number(from) {
        return MessageFrom::Thread { number };
    }
    if let Some(outsider) = outsider(from) {
        return outsider;
    }
    match from {
        "the coordinator, forwarding your message" => MessageFrom::Forwarded {
            note: None,
            also_in: Vec::new(),
        },
        Entry::THREAD_UPDATES => MessageFrom::Updates {
            folds_answer: false,
        },
        Entry::CARD_ANSWERS | YOUR_QUESTION => MessageFrom::answer(),
        "the coordinator" | "the coordinator's plan" => MessageFrom::Coordinator,
        "an agent's automation" => MessageFrom::Automation,
        other => {
            let name = other.strip_prefix("the coordinator of ").unwrap_or(other);
            // (Without the marks it can be part of the name.)
            let (name, may_answer) = match without_allowed(name) {
                (quoted, true) if quoted.ends_with('\u{201D}') => (quoted, true),
                _ => (name, false),
            };
            let name = name.trim_matches(['\u{201C}', '\u{201D}']);
            MessageFrom::OtherProject {
                name: one_line(name, 200),
                thread: None,
                answers: false,
                may_answer,
            }
        }
    }
}

fn without_allowed(from: &str) -> (&str, bool) {
    match from.strip_suffix(crate::chat::MAY_ANSWER) {
        Some(from) => (from, true),
        None => (from, false),
    }
}

/// A thread of another project there, or a chat outside projects: "thread t3 of “Site” (chat-1a2b3c4d)". Its id is only that address, by
/// which nothing here is opened.
fn outsider(from: &str) -> Option<MessageFrom> {
    let (from, may_answer) = without_allowed(from);
    let (called, address) = from.strip_suffix(')')?.rsplit_once(" (")?;
    let digits = address.strip_prefix("chat-")?;
    if digits.len() != 8 || !digits.bytes().all(|one| one.is_ascii_hexdigit()) {
        return None;
    }
    let thread = ThreadId(address.to_owned());
    let (who, name) = called.strip_suffix('\u{201D}')?.split_once('\u{201C}')?;
    if who == "the chat " {
        let title = one_line(name, 200);
        return Some(MessageFrom::OtherChat { title, thread });
    }
    Some(MessageFrom::OtherThread {
        number: who
            .strip_prefix("thread t")?
            .strip_suffix(" of ")?
            .parse()
            .ok()?,
        project: one_line(name, 200),
        thread,
        may_answer,
    })
}

fn is_going(tool: &Tool) -> bool {
    matches!(tool.status.as_str(), "pending" | "inProgress")
}

/// The numbers of an activity's tools, within its entry. The oldest of many go: the others keep theirs.
fn numbered(activity: &Activity) -> impl Iterator<Item = (&Tool, u64)> {
    let gone = u64::try_from(activity.dropped).unwrap_or(0).min(ROOM / 2);
    let tools = activity.tools.iter().take(aere_wire::MAX_TOOLS);
    tools.zip(gone + 1..)
}

/// The numbers of what isn't over in an entry.
fn going(entry: &Entry) -> Vec<u64> {
    match &entry.activity {
        Some(activity) if entry.kind == "activity" => {
            let thinks = activity.is_running && activity.tools.is_empty();
            let tools = numbered(activity).filter(|(tool, _)| is_going(tool));
            let tools = tools.map(|(_, after)| after);
            thinks.then_some(0).into_iter().chain(tools).collect()
        }
        _ if entry.is_streaming == Some(true) => vec![0],
        _ => Vec::new(),
    }
}

fn steps(activity: &Activity, item: impl Fn(u64, bool, i64, ItemBody) -> Item) -> Vec<Item> {
    let mut items = Vec::new();
    if !activity.thought.is_empty() || activity.tools.is_empty() {
        let thinks = activity.is_running && activity.tools.is_empty();
        let text = activity.thought.clone();
        let seconds = activity.thought_seconds.unwrap_or(0);
        items.push(item(0, thinks, seconds, ItemBody::Reasoning { text }));
    }
    items
        .extend(numbered(activity).map(|(tool, after)| item(after, is_going(tool), 0, call(tool))));
    items
}

/// What stands in `input` is only what the app shows, never a path that it would open here.
fn call(tool: &Tool) -> ItemBody {
    let (tool_kind, name) = match tool.kind.as_str() {
        "execute" => (ToolKind::Command, "Bash"),
        "edit" => (ToolKind::FileChange, "Edit"),
        "read" => (ToolKind::FileRead, "Read"),
        "search" => (ToolKind::Search, "Search"),
        "fetch" => (ToolKind::WebFetch, "Fetch"),
        _ => (ToolKind::Other, "Tool"),
    };
    let words = tool.words.as_ref().or(tool.summary.as_ref());
    let mut title = one_line(words.unwrap_or(&tool.title), 1_000);
    let mut input = json!({});
    let mut said = Vec::new();
    match tool_kind {
        ToolKind::Command => {
            if let Some(command) = &tool.detail {
                input = json!({ "command": command });
            }
        }
        ToolKind::FileChange => said.extend(tool.changes.iter().flatten().map(written)),
        _ => said.extend(tool.detail.clone()),
    }
    if title.is_empty() {
        title = name.to_owned();
    }
    said.extend(tool.output.clone().filter(|output| !output.is_empty()));
    ItemBody::ToolCall {
        tool: name.to_owned(),
        tool_kind,
        title,
        input,
        output: (!said.is_empty()).then(|| said.join("\n\n")),
        is_error: tool.status == "failed",
        images: Vec::new(),
    }
}

/// A change of a file as a patch.
fn written(change: &FileChange) -> String {
    let mut text = one_line(&change.path, 1_000);
    if change.is_patch == Some(true) {
        return format!("{text}\n{}", change.new);
    }
    let old = change
        .old
        .iter()
        .flat_map(|old| old.lines())
        .map(|it| ('-', it));
    for (sign, line) in old.chain(change.new.lines().map(|it| ('+', it))) {
        text.push('\n');
        text.push(sign);
        text.push_str(line);
    }
    text
}

/// What stands around it. The question keeps its own words, and the page shows them as such.
fn around(chat: &Chat) -> MachineChatState {
    let state = &chat.state;
    let line = |text: &str| one_line(text, 300);
    MachineChatState {
        is_gone: false,
        title: line(&state.title),
        agent: one_line(&state.agent, 60),
        agent_name: one_line(&state.agent_name, 60),
        is_coordinator: state.is_coordinator,
        status: one_line(&state.status, 20),
        line: line(&state.line),
        waiting: state
            .waiting
            .iter()
            .take(MAX_WAITING)
            .map(|text| line(text))
            .collect(),
        ask: state
            .ask
            .as_ref()
            .and_then(|ask| serde_json::to_value(ask).ok()),
        asks_more: u32::try_from(state.asks_more.clamp(0, 999)).unwrap_or(0),
        closed: state.closed.as_deref().map(line),
        is_cut: chat.is_cut || chat.entries.len() > MAX_ENTRIES,
        is_unseen: state.is_unseen == Some(true),
        on_machines: (state.machines.iter().flatten().take(MAX_ON_MACHINES))
            .map(|on| OnMachine {
                id: on.id.to_string(),
                name: one_line(&on.name, 100),
            })
            .collect(),
    }
}
