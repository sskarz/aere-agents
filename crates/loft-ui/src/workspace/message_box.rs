// Changed for Aere Agents: new here.
//! What is written while an agent works goes the way that agent's own terminal does it: which key puts it into the turn,
//! which one behind it, what stops the turn and what takes a message back. The rules are `aere_box::queue`; this is where
//! they meet the keys and the queue. An agent whose ways aren't known (Kiro, one of the person's own) keeps to one rule:
//! Return queues, ⌘Return steers.

use super::{SteerMessage, WorkspaceView, harness_name};
use crate::its_window::ItsWindow as _;
use crate::store::Outgoing;
use aere_box::Agent;
use aere_box::queue::{Delivery, Key, MOST_QUEUED, Style};
use gpui_kit::component::input::{BufferPoint, TextareaState};
use gpui_kit::{Context, Entity, Focusable as _, KeyBinding, Window, actions};
use loft_client::model::ThreadModel;
use loft_protocol::{Item, ItemBody, ItemStatus, QueuedMessage, Thread, ThreadId, Turn, TurnId};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

actions!(
    agentloft,
    [
        /// ⌃Return.
        BoxControlReturn,
        /// ⌃X: the Return after it queues.
        BoxLeader,
        /// ⌃Q.
        BoxControlQ,
        /// ⌥M.
        BoxOptionM,
        /// ⌥↑.
        BoxOptionUp,
        /// ⌃U.
        BoxControlU,
        /// ⌥Return: a new line, as ⇧Return.
        BoxNewLine,
        /// ⌘U: files for the message.
        AttachFiles,
        /// Esc where nothing has the keys: the conversation.
        StopFromChat
    ]
);

const COMPOSER: Option<&str> = Some("Composer > Input");
/// How long ⌃X waits for its Return.
const LEADER: Duration = Duration::from_secs(2);
/// Two presses of Esc are one after the other within this.
const TWICE: Duration = Duration::from_millis(500);
/// So long after an answer ended a stop is still meant for it.
const JUST_RESTED: Duration = Duration::from_secs(1);
/// Its settings are a few lines.
const MOST_SETTINGS: u64 = 1024 * 1024;

/// Bound before the shortcuts the person may change: on Linux and Windows ⌃Return is also "send now", ⌃Q quits and ⌃U
/// attaches files.
pub(super) fn key_bindings() -> Vec<KeyBinding> {
    let mut keys = vec![
        KeyBinding::new("ctrl-enter", BoxControlReturn, COMPOSER),
        KeyBinding::new("alt-m", BoxOptionM, COMPOSER),
        KeyBinding::new("alt-up", BoxOptionUp, COMPOSER),
        KeyBinding::new("ctrl-u", BoxControlU, COMPOSER),
        KeyBinding::new("alt-enter", BoxNewLine, COMPOSER),
        KeyBinding::new("escape", StopFromChat, Some("Workspace")),
    ];
    if crate::host::is_mac() {
        keys.extend([
            KeyBinding::new("ctrl-x", BoxLeader, COMPOSER),
            KeyBinding::new("ctrl-q", BoxControlQ, COMPOSER),
            KeyBinding::new("cmd-u", AttachFiles, COMPOSER),
        ]);
    }
    keys
}

/// How the box hands a message over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Way {
    /// Return, or the Send button.
    Return,
    /// The agent's key for the other way than Return's.
    Other,
    /// Behind what waits, and then everything now.
    Now,
    /// Into the turn that runs.
    Steer,
}

/// What the window keeps for its message boxes.
#[derive(Default)]
pub(super) struct MessageBox {
    /// ⌃X was pressed.
    leader_at: Option<web_time::Instant>,
    /// Esc was pressed once, in this chat.
    escape_at: Option<(ThreadId, web_time::Instant)>,
    /// The chip that came or went last, for undo.
    folded: Option<Folded>,
    /// The chat whose box files are dragged over.
    files_over: Option<ThreadId>,
    /// What a command had to say, over the box until the next message.
    notes: HashMap<ThreadId, Note>,
    /// Antigravity's own setting, and the turn it was read for.
    sends_immediately: bool,
    read_for: HashMap<ThreadId, Option<TurnId>>,
    /// The chat whose turn was stopped here: what waits in it comes back into the box, also what the agent had but hadn't
    /// read when it stopped.
    comes_back: Option<ThreadId>,
    /// The chats that worked when they were last looked at, and the one that came to rest last.
    busy: HashSet<ThreadId>,
    rested: Option<(ThreadId, web_time::Instant)>,
    /// In a test: where its settings are.
    #[cfg(all(test, feature = "test-support"))]
    pub(super) antigravity: Option<PathBuf>,
}

struct Folded {
    thread_id: ThreadId,
    text: String,
    /// Its chip is in the box.
    is_there: bool,
    is_undone: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Note {
    pub text: String,
    pub is_problem: bool,
}

/// Whether the person wrote a queued message, or answered or passed it on: it is theirs to change, and waits over the box.
pub(crate) fn is_the_persons(m: &QueuedMessage) -> bool {
    m.is_the_persons()
}

/// The keys as a Mac writes them, in the words of the other systems.
fn keys_here(hint: String, is_mac: bool) -> String {
    match is_mac {
        true => hint,
        false => hint.replace('⌃', "Ctrl+").replace('⌥', "Alt+"),
    }
}

/// What the words in the empty box go by, besides the chat.
#[derive(Default)]
pub(super) struct Says<'a> {
    pub suggestion: Option<&'a str>,
    /// The agent asks something, and a message is the answer.
    pub asks_in_words: bool,
    /// Antigravity's own setting.
    pub sends_immediately: bool,
    /// The name of the chat's project.
    pub project: Option<String>,
    /// It is the thread that stands beside its project's chat.
    pub is_beside: bool,
    pub now_ms: i64,
}

/// The turn waits until there is memory for its agent.
fn waits_for_memory(model: &ThreadModel) -> bool {
    model.items.iter().rev().take(MOST_AFTER).any(|item| {
        item.status == ItemStatus::InProgress
            && matches!(&item.body, ItemBody::Notice { text, .. } if text == loft_protocol::WAITS_FOR_MEMORY)
    })
}

/// So many items may have come after the notice that a turn waits.
const MOST_AFTER: usize = 16;

/// Nothing came from the agent in this chat yet: this is its first turn, or it has no session.
fn is_starting(model: &ThreadModel, turn: &Turn) -> bool {
    let is_its = |item: &Item| {
        item.turn_id.as_ref() == Some(&turn.id)
            && !matches!(
                item.body,
                ItemBody::UserMessage { .. } | ItemBody::Notice { .. }
            )
    };
    // (Some have an id before they are there.)
    let is_first = model.turns.len() == 1 && !model.older;
    (is_first || model.thread.native_session_id.is_none()) && !model.items.iter().any(is_its)
}

/// The agent has had nothing to do for so long that its process was ended: the next message starts it again, with the same conversation.
/// (Nobody says so. It goes by the usual time, which someone may have set otherwise.)
fn is_resting(thread: &Thread, now_ms: i64) -> bool {
    let minutes = loft_config::HarnessConfig::default().idle_timeout_minutes;
    let is_long = now_ms - thread.last_used_ms() >= minutes as i64 * 60_000;
    is_long && thread.native_session_id.is_some() && !thread.is_waiting()
}

/// What the empty box says.
pub(super) fn placeholder(model: &ThreadModel, says: Says) -> String {
    let Says {
        suggestion,
        asks_in_words,
        sends_immediately,
        project,
        is_beside,
        now_ms,
    } = says;
    let thread = &model.thread;
    let name = harness_name(&thread.harness);
    if asks_in_words {
        return format!("Answer {name}…");
    }
    if model.open_requests().next().is_some() {
        return format!("Answer the card to let {name} go on…");
    }
    if let Some(turn) = model.running_turn() {
        if waits_for_memory(model) {
            return "Your message starts as soon as memory frees up…".to_owned();
        }
        if is_starting(model, turn) {
            return format!("Starting {name}…");
        }
        return match Agent::of(thread.harness.as_str()) {
            Some(agent) => {
                let hint = Style::of(agent, sends_immediately).placeholder(name);
                keys_here(hint, crate::host::is_mac())
            }
            None => format!("Queue for {name}…"),
        };
    }
    if let Some(suggestion) = suggestion {
        return suggestion.to_owned();
    }
    if thread.is_coordinator() {
        return match project {
            Some(name) if model.items.is_empty() => {
                format!(
                    "What should we work on in {}?",
                    crate::command_text::line(&name, 60)
                )
            }
            _ => "Message the coordinator…".to_owned(),
        };
    }
    if !thread.is_started() && thread.parent.is_none() {
        return match project {
            Some(name) => format!("Ask a question, or describe a job for {name}…"),
            None => "Ask a question, or describe a job…".to_owned(),
        };
    }
    if is_beside {
        return "Reply in thread…".to_owned();
    }
    if is_resting(thread, now_ms) {
        return format!("Ask {name}… it picks up where it left off");
    }
    format!("Ask {name}…")
}

impl WorkspaceView {
    /// The ways of the agent in this chat, where they are known.
    pub(super) fn ways(&self, thread_id: &ThreadId, cx: &gpui_kit::App) -> Option<Style> {
        let store = self.store.read(cx);
        let agent = Agent::of(store.workspace.thread(thread_id)?.harness.as_str())?;
        Some(Style::of(agent, self.message_box.sends_immediately))
    }

    pub(super) fn sends_immediately(&self) -> bool {
        self.message_box.sends_immediately
    }

    /// The person's messages that wait in this chat, the next one first.
    pub(super) fn waiting(&self, thread_id: &ThreadId, cx: &gpui_kit::App) -> Vec<QueuedMessage> {
        let store = self.store.read(cx);
        let Some(model) = (store.threads.get(thread_id)).and_then(|t| t.read(cx).model.as_ref())
        else {
            return Vec::new();
        };
        let mine = model.queue.iter().filter(|m| is_the_persons(m));
        mine.cloned().collect()
    }

    /// Something would go with Return: words, files, or notes on a page.
    pub(super) fn holds_a_message(&self, thread_id: &ThreadId, cx: &gpui_kit::App) -> bool {
        let is_typed =
            (self.composers.get(thread_id)).is_some_and(|c| !c.read(cx).value().trim().is_empty());
        is_typed || self.is_dictating(thread_id) || self.holds_more_than_words(thread_id)
    }

    fn holds_more_than_words(&self, thread_id: &ThreadId) -> bool {
        fn some<T>(map: &HashMap<ThreadId, Vec<T>>, id: &ThreadId) -> bool {
            map.get(id).is_some_and(|list| !list.is_empty())
        }
        some(&self.attachments, thread_id)
            || some(&self.pasted, thread_id)
            || some(&self.page_notes, thread_id)
            || some(&self.doc_notes, thread_id)
            || some(&self.diff_notes, thread_id)
    }

    /// Whether one more message has room in line. Said with a beep if not: it stays in the box.
    pub(super) fn has_room_for_one_more(
        &self,
        thread_id: &ThreadId,
        window: &Window,
        cx: &gpui_kit::App,
    ) -> bool {
        let has_room = self.waiting(thread_id, cx).len() < MOST_QUEUED;
        if !has_room {
            window.play_system_bell();
        }
        has_room
    }

    /// A message leaves the box, the agent's own way.
    pub(super) fn hand_in(
        &mut self,
        id: ThreadId,
        message: Outgoing,
        way: Way,
        cx: &mut Context<Self>,
    ) {
        if self.message_box.comes_back.as_ref() == Some(&id) {
            self.message_box.comes_back = None;
        }
        let ways = self.ways(&id, cx);
        let is_running = self.is_running(&id, cx);
        let can_steer = (self.store.read(cx).workspace.thread(&id))
            .is_some_and(|t| crate::model_picker::can_steer(&t.harness));
        // A command is one only by itself, after the turn.
        let is_command = ways.is_some() && message.text.starts_with('/');
        let into_turn = match (way, ways) {
            (Way::Steer, _) => true,
            (Way::Return, Some(ways)) => ways.return_delivers == Delivery::IntoTurn,
            (Way::Other, Some(ways)) => ways.return_delivers == Delivery::AfterTurn,
            (Way::Return | Way::Other | Way::Now, _) => false,
        };
        // A turn that failed left messages waiting: this one goes behind them, and they all go.
        let goes_behind = !is_running && ways.is_some() && !self.waiting(&id, cx).is_empty();
        self.store.update(cx, |store, cx| {
            if way == Way::Now || goes_behind {
                store.enqueue_and_send(id, message, cx);
            } else if !is_running && message.reply.is_none() {
                store.send_outgoing(id, message, cx);
            } else if !is_running {
                // `Enqueue` dispatches immediately when idle while carrying typed `reply` provenance.
                store.enqueue(id, message, cx);
            } else if into_turn && can_steer && !is_command {
                store.steer(id, message, cx);
            } else {
                store.enqueue(id, message, cx);
            }
        });
    }

    /// One of the agents' own keys was pressed in the box. `false`: this agent has no use for it now.
    pub(super) fn queue_key(
        &mut self,
        thread_id: &ThreadId,
        key: Key,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.completion.is_some() {
            return false;
        }
        let (Some(ways), Some(composer)) = (
            self.ways(thread_id, cx),
            self.composers.get(thread_id).cloned(),
        ) else {
            return false;
        };
        if !composer.read(cx).focus_handle(cx).is_focused(window) {
            return false;
        }
        let waiting = self.waiting(thread_id, cx);
        if key == ways.take_back && !waiting.is_empty() {
            let from = if ways.takes_all_back {
                0
            } else {
                waiting.len() - 1
            };
            if !self.take_back(thread_id, waiting[from..].to_vec(), window, cx) {
                window.play_system_bell();
            }
            return true;
        }
        let is_busy = self.is_busy(thread_id, cx);
        let holds = self.holds_a_message(thread_id, cx);
        if ways.send_now == Some(key) && (is_busy || !waiting.is_empty()) {
            if holds {
                self.submit(thread_id, &composer, window, cx, Way::Now);
            } else if !waiting.is_empty() {
                self.store
                    .update(cx, |s, cx| s.send_queue_now(thread_id.clone(), None, cx));
            }
            return true;
        }
        if !is_busy || !holds || !ways.other_way.contains(&key) {
            return false;
        }
        self.submit(thread_id, &composer, window, cx, Way::Other);
        true
    }

    /// ⌃X: whether the agent waits for a Return after it.
    pub(super) fn leader_key(&mut self, thread_id: &ThreadId, cx: &mut Context<Self>) -> bool {
        let is_one = self.is_busy(thread_id, cx)
            && (self.ways(thread_id, cx)).is_some_and(|w| w.other_way.contains(&Key::LeaderReturn));
        if is_one {
            self.message_box.leader_at = Some(cx.background_executor().now());
        }
        is_one
    }

    /// Return: whether it belongs to a ⌃X just before, and was used.
    pub(super) fn is_leaders_return(
        &mut self,
        thread_id: &ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let now = cx.background_executor().now();
        let at = self.message_box.leader_at.take();
        at.is_some_and(|at| now.duration_since(at) < LEADER)
            && self.queue_key(thread_id, Key::LeaderReturn, window, cx)
    }

    /// What the box says from now on, which nobody typed.
    pub(super) fn fill_box(
        &mut self,
        thread_id: &ThreadId,
        composer: &Entity<TextareaState>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        composer.update(cx, |c, cx| {
            c.set_value(text.to_owned(), window, cx);
            c.set_selected_range(text.len()..text.len(), cx);
        });
        self.message_box.folded = None;
        // The draft that is kept is this one now.
        if text.trim().is_empty() {
            self.typed.remove(thread_id);
        } else {
            self.typed.insert(thread_id.clone());
        }
        self.queue_draft_save(thread_id, composer, cx);
    }

    /// Something was typed: no Return after ⌃X, and undo is the text's again.
    pub(super) fn box_changed(&mut self) {
        self.message_box.leader_at = None;
        self.message_box.folded = None;
    }

    // -- pasted text ------------------------------------------------------------

    /// A long pasted text waits as a chip.
    pub(super) fn fold_pasted(
        &mut self,
        thread_id: &ThreadId,
        text: String,
        cx: &mut Context<Self>,
    ) {
        self.pasted
            .entry(thread_id.clone())
            .or_default()
            .push(text.clone());
        self.message_box.folded = Some(Folded {
            thread_id: thread_id.clone(),
            text,
            is_there: true,
            is_undone: false,
        });
        cx.notify();
    }

    /// The chip's ×.
    pub(super) fn unfold(&mut self, thread_id: &ThreadId, ix: usize, cx: &mut Context<Self>) {
        let list = self.pasted.get_mut(thread_id);
        if let Some(list) = list.filter(|list| ix < list.len()) {
            self.message_box.folded = Some(Folded {
                thread_id: thread_id.clone(),
                text: list.remove(ix),
                is_there: false,
                is_undone: false,
            });
        }
        cx.notify();
    }

    /// Undo, or with `again` redo, right after a chip came or went: that is what it takes back.
    pub(super) fn undo_fold(
        &mut self,
        thread_id: &ThreadId,
        again: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(folded) = (self.message_box.folded.as_mut())
            .filter(|f| f.thread_id == *thread_id && f.is_undone == again)
        else {
            return false;
        };
        let list = self.pasted.entry(thread_id.clone()).or_default();
        if folded.is_there {
            if let Some(ix) = list.iter().rposition(|text| *text == folded.text) {
                list.remove(ix);
            }
        } else {
            list.push(folded.text.clone());
        }
        folded.is_there = !folded.is_there;
        folded.is_undone = !again;
        cx.notify();
        true
    }

    /// Files are dragged over the box, or left it.
    pub(super) fn files_are_over(
        &mut self,
        thread_id: &ThreadId,
        is_over: bool,
        cx: &mut Context<Self>,
    ) {
        let was_over = self.message_box.files_over.as_ref() == Some(thread_id);
        if is_over != was_over {
            self.message_box.files_over = is_over.then(|| thread_id.clone());
            cx.notify();
        }
    }

    pub(super) fn has_files_over(&self, thread_id: &ThreadId, cx: &gpui_kit::App) -> bool {
        cx.has_active_drag() && self.message_box.files_over.as_ref() == Some(thread_id)
    }

    /// One of Codex's own commands: it takes nothing but words, so what else is in the box stays there.
    pub(super) fn takes_only_words(
        &self,
        thread_id: &ThreadId,
        typed: &str,
        cx: &gpui_kit::App,
    ) -> bool {
        let Some(name) = typed
            .strip_prefix('/')
            .and_then(|t| t.split_whitespace().next())
        else {
            return false;
        };
        let is_codex = (self.store.read(cx).workspace.thread(thread_id))
            .is_some_and(|t| t.harness.as_str() == loft_protocol::HarnessId::CODEX);
        is_codex
            && self.holds_more_than_words(thread_id)
            && (self.listed_commands(thread_id, cx).iter()).any(|c| c.builtin && c.name == name)
    }

    /// ↑ with the caret in the first line, where that takes back what waits.
    pub(super) fn up_takes_back(
        &mut self,
        thread_id: &ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let is_on_first_line = self.composers.get(thread_id).is_some_and(|c| {
            let c = c.read(cx);
            is_on_first_line(c, &c.value(), c.cursor())
        });
        is_on_first_line && self.queue_key(thread_id, Key::UpOnFirstLine, window, cx)
    }

    /// ⌃Return (on Linux and Windows also the "send now" shortcut).
    pub(super) fn control_return(
        &mut self,
        thread_id: &ThreadId,
        composer: &Entity<TextareaState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_enter_of_before(cx) {
            return;
        }
        let is_mac = crate::host::is_mac();
        if self.queue_key(thread_id, Key::ControlReturn, window, cx) {
            return;
        }
        if is_mac {
            cx.propagate();
        } else {
            self.steer(thread_id, composer, window, cx);
        }
    }

    /// The keys above, on the element that holds the box.
    pub(super) fn with_queue_keys<E: gpui_kit::InteractiveElement>(
        &self,
        element: E,
        thread_id: &ThreadId,
        composer: &Entity<TextareaState>,
        cx: &mut Context<Self>,
    ) -> E {
        macro_rules! key {
            ($element:expr, $action:ty, $key:expr) => {{
                let id = thread_id.clone();
                $element.on_action(cx.listener(move |this, _: &$action, window, cx| {
                    if !this.queue_key(&id, $key, window, cx) {
                        cx.propagate();
                    }
                }))
            }};
        }
        let element = key!(element, BoxControlQ, Key::ControlQ);
        let element = key!(element, BoxOptionM, Key::OptionM);
        let element = key!(element, BoxOptionUp, Key::OptionUp);
        let (id, box_) = (thread_id.clone(), composer.clone());
        let element = element.on_action(cx.listener(move |this, _: &SteerMessage, window, cx| {
            // ⌘Return on a Mac; elsewhere it is ⌃Return, which some agents have a use of their own for.
            if crate::host::is_mac() {
                this.steer(&id, &box_, window, cx);
            } else {
                this.control_return(&id, &box_, window, cx);
            }
        }));
        let (id, box_) = (thread_id.clone(), composer.clone());
        let element =
            element.on_action(cx.listener(move |this, _: &BoxControlReturn, window, cx| {
                this.control_return(&id, &box_, window, cx);
            }));
        let id = thread_id.clone();
        let element = element.on_action(cx.listener(move |this, _: &BoxLeader, _, cx| {
            if !this.leader_key(&id, cx) {
                cx.propagate();
            }
        }));
        let id = thread_id.clone();
        let element = element.on_action(cx.listener(move |this, _: &BoxControlU, window, cx| {
            if this.queue_key(&id, Key::ControlU, window, cx) {
                return;
            }
            // ⌘U is Ctrl+U there.
            if crate::host::is_mac() {
                cx.propagate();
            } else {
                this.pick_files(id.clone(), false, cx);
            }
        }));
        let id = thread_id.clone();
        let element = element.on_action(cx.listener(move |this, _: &AttachFiles, _, cx| {
            this.pick_files(id.clone(), false, cx);
        }));
        let id = thread_id.clone();
        element.on_action(cx.listener(move |this, _: &BoxNewLine, window, cx| {
            this.new_line(&id, window, cx);
        }))
    }

    /// ⇧Return or ⌥Return: a new line, on which a list goes on by itself.
    pub(super) fn new_line(
        &mut self,
        thread_id: &ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(composer) = self.composers.get(thread_id).cloned() {
            composer.update(cx, |c, cx| new_line_in(c, window, cx));
        }
    }

    // -- stopping --------------------------------------------------------------

    /// A turn runs, or what an agent left running does.
    pub(super) fn is_busy(&self, thread_id: &ThreadId, cx: &gpui_kit::App) -> bool {
        let store = self.store.read(cx);
        let starts_again = (store.threads.get(thread_id))
            .and_then(|t| t.read(cx).model.as_ref())
            .is_some_and(|m| m.thread.starts_again);
        starts_again || self.is_running(thread_id, cx)
    }

    /// The same, or subagents and commands work on though its answer is over.
    pub(super) fn can_stop(&self, thread_id: &ThreadId, cx: &gpui_kit::App) -> bool {
        let store = self.store.read(cx);
        let works_on = (store.threads.get(thread_id))
            .and_then(|t| t.read(cx).model.as_ref())
            .is_some_and(|m| !m.thread.waiting_on.is_empty());
        // (Another machine is only told to stop an answer.)
        (works_on && thread_id.is_there().is_none()) || self.is_busy(thread_id, cx)
    }

    /// Stops the turn. What waits goes next where the agent's terminal does that (the engine sees to it); with the others
    /// it comes back into the box.
    pub(super) fn stop(
        &mut self,
        thread_id: &ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = thread_id.clone();
        if !self.is_busy(thread_id, cx) {
            // A press that was meant for the answer, or the second one of a double-click, isn't for what works on.
            let now = cx.background_executor().now();
            let rested = self.message_box.rested.as_ref();
            if !rested.is_some_and(|(of, at)| *of == id && now.duration_since(*at) < JUST_RESTED) {
                self.store.update(cx, |s, cx| s.stop_work(id, cx));
            }
            return;
        }
        self.store.update(cx, |s, cx| s.interrupt(id, cx));
        let comes_back = (self.ways(thread_id, cx)).is_some_and(|ways| !ways.goes_after_stop);
        if comes_back {
            self.message_box.comes_back = Some(thread_id.clone());
            self.bring_back(thread_id, window, cx);
        }
    }

    fn bring_back(&mut self, thread_id: &ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        let waiting = self.waiting(thread_id, cx);
        if !waiting.is_empty() {
            self.back_into_the_box(thread_id, waiting, window, cx);
        }
    }

    /// Something changed in this chat: once a turn that was stopped here is over, what is in line by then comes back too.
    pub(super) fn look_for_the_stopped(
        &mut self,
        thread_id: &ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_busy = self.is_busy(thread_id, cx);
        if is_busy {
            self.message_box.busy.insert(thread_id.clone());
        } else if self.message_box.busy.remove(thread_id) {
            let now = cx.background_executor().now();
            self.message_box.rested = Some((thread_id.clone(), now));
        }
        if self.message_box.comes_back.as_ref() == Some(thread_id) && !is_busy {
            self.message_box.comes_back = None;
            self.bring_back(thread_id, window, cx);
        }
    }

    /// Esc in this chat. `false`: nothing runs in it.
    pub(super) fn escape_stops(
        &mut self,
        thread_id: &ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.is_busy(thread_id, cx) {
            return false;
        }
        let asks = (self.store.read(cx).threads.get(thread_id))
            .and_then(|t| t.read(cx).model.as_ref())
            .is_some_and(|m| m.open_requests().next().is_some());
        let twice = (self.ways(thread_id, cx)).is_some_and(|w| w.stops_on_second_escape) && !asks;
        let now = cx.background_executor().now();
        let before = self.message_box.escape_at.take();
        if twice
            && !before.is_some_and(|(id, at)| id == *thread_id && now.duration_since(at) < TWICE)
        {
            self.message_box.escape_at = Some((thread_id.clone(), now));
            cx.notify();
            let id = thread_id.clone();
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(TWICE).await;
                let _ = this.update(cx, |this, cx| {
                    let armed = &mut this.message_box.escape_at;
                    if armed
                        .as_ref()
                        .is_some_and(|(of, at)| *of == id && *at == now)
                    {
                        *armed = None;
                        cx.notify();
                    }
                });
            })
            .detach();
            return true;
        }
        self.stop(thread_id, window, cx);
        true
    }

    /// Esc with the keys nowhere, in the conversation say.
    pub(super) fn stop_from_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.store.read(cx).selected.clone();
        let has_keys = !self.focus.is_focused(window);
        // (Threads picked together in the sidebar are let go first. So does what lies over the chat close first, or beside it on a
        // project's page.)
        let is_covered = matches!(
            self.innermost(cx),
            super::leaving::Innermost::Artifact | super::leaving::Innermost::Beside
        ) || self.sides.is_out() && self.panel.read(cx).maximized;
        let is_elses = has_keys || is_covered || self.is_picking || !self.multi.is_empty();
        if is_elses || !id.is_some_and(|id| self.escape_stops(&id, window, cx)) {
            cx.propagate();
        }
    }

    /// Esc in the box: what is open over it closes, then the turn stops.
    pub(super) fn escape_in_box(
        &mut self,
        thread_id: &ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.completion.take().is_some()
            || self.cancel_dictation(cx)
            || self.cancel_reply(thread_id, cx)
        {
            cx.stop_propagation();
            cx.notify();
        } else if self.escape_stops(thread_id, window, cx) {
            cx.stop_propagation();
        }
    }

    // -- a queued message, taken back ------------------------------------------

    /// These come out of line and into the box, before what is typed there. `false`: the box can't hold their files, and
    /// they go on waiting.
    pub(super) fn take_back(
        &mut self,
        thread_id: &ThreadId,
        messages: Vec<QueuedMessage>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let files: usize = messages.iter().map(|m| m.attachments.len()).sum();
        let there = self.attachments.get(thread_id).map_or(0, Vec::len);
        if files > 0 && there + files > crate::attachments::MAX_IMAGES {
            return false;
        }
        self.back_into_the_box(thread_id, messages, window, cx);
        true
    }

    fn back_into_the_box(
        &mut self,
        thread_id: &ThreadId,
        messages: Vec<QueuedMessage>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The engine says of each whether it still waited: one that just went is no draft any more.
        let asked: Vec<_> = (messages.into_iter())
            .map(|m| {
                let (tell, hear) = futures::channel::oneshot::channel();
                let body = loft_protocol::Request::Dequeue {
                    thread_id: thread_id.clone(),
                    id: m.id,
                };
                self.store.update(cx, |store, cx| {
                    store.request_result(body, cx, |_, result, _| {
                        let _ = tell.send(result.is_ok());
                    });
                });
                (m, hear)
            })
            .collect();
        let thread_id = thread_id.clone();
        cx.spawn_in(window, async move |this, cx| {
            let mut back = Vec::new();
            for (message, was_there) in asked {
                if was_there.await == Ok(true) {
                    back.push(message);
                }
            }
            let _ = this.update_here(cx, |this, window, cx| {
                if !back.is_empty() {
                    this.put_back(&thread_id, back, window, cx);
                }
            });
        })
        .detach();
    }

    fn put_back(
        &mut self,
        thread_id: &ThreadId,
        messages: Vec<QueuedMessage>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(thread) = self.store.read(cx).threads.get(thread_id).cloned() else {
            return;
        };
        // Threads they carried as context come back as chips, and a queued
        // reply restores its docked quote bar instead of raw header text.
        let mut texts = Vec::with_capacity(messages.len());
        let mut threads = Vec::new();
        for m in &messages {
            let (said, refs) = crate::thread_ref::split(&m.text);
            threads.extend(refs);
            let text = match crate::reply::ReplyRef::from_message_from(m.from.as_ref()) {
                Some(reply) => match self.replying_to.get(thread_id) {
                    None => {
                        let stripped = crate::reply::strip_prompt_prefix(&said, &reply).to_owned();
                        self.replying_to.insert(thread_id.clone(), reply);
                        stripped
                    }
                    Some(existing) if existing == &reply => {
                        crate::reply::strip_prompt_prefix(&said, &reply).to_owned()
                    }
                    Some(_) => said.into_owned(),
                },
                None => said.into_owned(),
            };
            texts.push(text);
        }
        let chips = self.pasted.entry(thread_id.clone()).or_default();
        for thread in threads {
            let line = thread.to_text();
            if !chips.contains(&line) {
                chips.push(line);
            }
        }
        let composer = self.composer_for(&thread, window, cx);
        let has_keys = self.may_have_keys(thread_id, window, cx);
        composer.update(cx, |c, cx| {
            let typed = c.value().to_string();
            let texts = texts.iter().map(|t| &**t).filter(|t| !t.is_empty());
            let text = aere_box::queue::taken_back(texts, &typed);
            let end = text.len();
            c.set_value(text, window, cx);
            c.set_selected_range(end..end, cx);
            if has_keys {
                c.focus(window, cx);
            }
        });
        // Listed, and kept, also when nobody is in that chat.
        self.typed.insert(thread_id.clone());
        self.queue_draft_save(thread_id, &composer, cx);
        let files = messages.into_iter().flat_map(|m| m.attachments).collect();
        self.files_back(thread_id, files, cx);
        cx.notify();
    }

    /// Whether the box of this chat may take the keyboard by itself: what comes back to it later must not take it from another chat.
    pub(super) fn may_have_keys(
        &self,
        id: &ThreadId,
        window: &mut Window,
        cx: &mut gpui_kit::App,
    ) -> bool {
        use gpui_kit::component::WindowExt as _;
        self.store.read(cx).active_thread() == Some(id) && !window.has_active_dialog(cx)
    }

    /// Files the engine has by now, read back for the box. (On this computer all but pictures stay where they are.)
    fn files_back(
        &mut self,
        thread_id: &ThreadId,
        files: Vec<loft_protocol::AttachmentRef>,
        cx: &mut Context<Self>,
    ) {
        if files.is_empty() {
            return;
        }
        let Some(client) = self.store.read(cx).client() else {
            return;
        };
        let by_path = !self.store.read(cx).is_elsewhere();
        let thread_id = thread_id.clone();
        cx.spawn(async move |this, cx| {
            let mut back = Vec::new();
            for a in files {
                if by_path && !a.is_image() {
                    let path = PathBuf::from(&a.path);
                    let there = path.clone();
                    let size = (cx.background_executor())
                        .spawn(
                            async move { std::fs::metadata(&there).ok().filter(|m| m.is_file()) },
                        )
                        .await
                        .map(|m| m.len());
                    if let Some(size) = size {
                        back.push(crate::attachments::PendingImage::local_file(
                            a.name, path, size,
                        ));
                        continue;
                    }
                }
                let mut data = Vec::new();
                loop {
                    let part = client
                        .request(loft_protocol::Request::ReadPath {
                            path: a.path.clone(),
                            thread_id: None,
                            offset: data.len() as u64,
                        })
                        .await;
                    let Ok(loft_protocol::Response::File { file }) = part else {
                        data.clear();
                        break;
                    };
                    data.extend_from_slice(&file.bytes.0);
                    if !file.truncated || file.bytes.0.is_empty() {
                        break;
                    }
                }
                let path = Path::new(&a.path);
                back.extend(crate::attachments::PendingImage::stored(a.name, path, data));
            }
            let _ = this.update(cx, |this, cx| {
                let room = this.room_for_files(&thread_id);
                if back.len() > room {
                    let left: Vec<String> = back.drain(room..).map(|f| f.name).collect();
                    this.note(&thread_id, crate::attachments::left_out(&left), true, cx);
                }
                this.add_images(&thread_id, back, cx);
            });
        })
        .detach();
    }

    pub(super) fn room_for_files(&self, thread_id: &ThreadId) -> usize {
        let there = self.attachments.get(thread_id).map_or(0, Vec::len);
        crate::attachments::MAX_IMAGES.saturating_sub(there)
    }

    // -- what the box says -----------------------------------------------------

    /// One line over the box, until the next message.
    pub(super) fn note(
        &mut self,
        thread_id: &ThreadId,
        text: impl Into<String>,
        is_problem: bool,
        cx: &mut Context<Self>,
    ) {
        let text = text.into();
        self.message_box
            .notes
            .insert(thread_id.clone(), Note { text, is_problem });
        cx.notify();
    }

    pub(super) fn forget_note(&mut self, thread_id: &ThreadId) {
        self.message_box.notes.remove(thread_id);
    }

    pub(super) fn note_in(&self, thread_id: &ThreadId) -> Option<Note> {
        let armed = self.message_box.escape_at.as_ref();
        if armed.is_some_and(|(id, _)| id == thread_id) {
            return Some(Note {
                text: "esc again to stop".to_owned(),
                is_problem: false,
            });
        }
        self.message_box.notes.get(thread_id).cloned()
    }

    /// Antigravity's own settings say what Return does while it works. Read once a turn, never written.
    pub(super) fn look_at_antigravity(
        &mut self,
        thread: &Entity<crate::store::ThreadState>,
        cx: &mut Context<Self>,
    ) {
        let Some(model) = thread.read(cx).model.as_ref() else {
            return;
        };
        let thread_id = model.thread.id.clone();
        let turn = model.running_turn().map(|t| t.id.clone());
        let is_it = Agent::of(model.thread.harness.as_str()) == Some(Agent::Antigravity);
        // Elsewhere the file is on that computer: what Antigravity does by default.
        if !is_it
            || self.message_box.read_for.get(&thread_id) == Some(&turn)
            || self.store.read(cx).is_elsewhere()
        {
            return;
        }
        self.message_box.read_for.insert(thread_id, turn);
        let file =
            std::env::home_dir().map(|home| home.join(".gemini/antigravity-cli/settings.json"));
        #[cfg(all(test, feature = "test-support"))]
        let file = file.and(self.message_box.antigravity.clone());
        let Some(file) = file else { return };
        cx.spawn(async move |this, cx| {
            let sends = (cx.background_executor())
                .spawn(async move { sends_immediately(&file) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.message_box.sends_immediately != sends {
                    this.message_box.sends_immediately = sends;
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

/// What the tests in a whole window look at.
#[cfg(all(test, feature = "test-support"))]
impl WorkspaceView {
    pub(crate) fn noted(&self, thread_id: &ThreadId) -> Option<String> {
        self.note_in(thread_id).map(|note| note.text)
    }

    pub(crate) fn goes_into_the_box(
        &self,
        thread_id: &ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.composers[thread_id].update(cx, |c, cx| c.focus(window, cx));
    }

    pub(crate) fn says_when_empty(&self, thread_id: &ThreadId) -> String {
        self.composer_placeholder[thread_id].clone()
    }

    pub(crate) fn files_in(&self, thread_id: &ThreadId) -> Vec<String> {
        let files = self.attachments.get(thread_id).into_iter().flatten();
        files.map(|file| file.name.clone()).collect()
    }

    /// Where Antigravity's settings are.
    pub(crate) fn reads(&mut self, file: PathBuf) {
        self.message_box.antigravity = Some(file);
    }

    pub(crate) fn listed_now(&self) -> Vec<String> {
        (self.completion.as_ref()).map_or(Vec::new(), |list| list.items.clone())
    }
}

fn sends_immediately(file: &Path) -> bool {
    use std::io::Read as _;
    // (Opening a pipe would wait for ever.)
    if !std::fs::metadata(file).is_ok_and(|m| m.is_file()) {
        return false;
    }
    let mut settings = String::new();
    let read = std::fs::File::open(file)
        .and_then(|file| file.take(MOST_SETTINGS).read_to_string(&mut settings));
    read.is_ok() && aere_box::queue::antigravity_sends_immediately(&settings)
}

/// The first line as it is drawn: a long one goes on under it.
fn is_on_first_line(composer: &TextareaState, text: &str, caret: usize) -> bool {
    let is_first = text.get(..caret).is_none_or(|t| !t.contains('\n'));
    let place = BufferPoint::new(0, caret);
    is_first && composer.display_map().buffer_pos_to_display_pos(place).row == 0
}

/// A new line where the caret is, with the next number, letter or bullet in a list. One step to undo.
pub(crate) fn new_line_in(
    c: &mut TextareaState,
    window: &mut Window,
    cx: &mut Context<TextareaState>,
) {
    let text = c.value().to_string();
    match aere_box::lists::new_line(&text, c.selected_range()) {
        Some(line) => {
            c.set_selected_range(line.range, cx);
            c.replace(line.text, window, cx);
            c.set_selected_range(line.caret..line.caret, cx);
        }
        None => c.replace("\n", window, cx),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn antigravitys_setting_is_read_from_its_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        assert!(!sends_immediately(&file));
        std::fs::write(&file, r#"{"queuedMessages":"send-immediately"}"#).unwrap();
        assert!(sends_immediately(&file));
        std::fs::write(&file, [0xff, 0xfe]).unwrap();
        assert!(!sends_immediately(&file));
    }
}
