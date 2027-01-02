// Changed for Aere Agents: new here.
//! The message box in the whole window: its keys while an agent works, what waits over it, the "/" list and its commands.
//! What reaches the engine is looked at, by a stand-in that says yes to everything.

use super::*;
use loft_protocol::{Item, ItemId, ItemStatus, PermissionMode, Request, ThreadStatus};
use std::rc::Rc;

const CHAT: &str = "chat";

/// What was asked of the engine, as far as the box asks for it.
#[derive(Debug, PartialEq, Eq)]
enum Asked {
    Sent(String),
    Steered(String),
    Queued(String),
    SentNow(Option<u64>),
    TookOut(u64),
    Stopped,
    StoppedAll,
    Model(Option<String>),
    Renamed(String),
    Mode(Option<String>),
    Moved(u64, u64),
    New,
}
use Asked::*;

fn sent(words: &str) -> Asked {
    Sent(words.into())
}
fn steered(words: &str) -> Asked {
    Steered(words.into())
}
fn queued(words: &str) -> Asked {
    Queued(words.into())
}

/// These wait, the ids counting from 1.
fn waiting(messages: &[&str]) -> Vec<Value> {
    let one = |(ix, text): (usize, &&str)| json!({"id": ix + 1, "text": text, "queued_at_ms": 0});
    messages.iter().enumerate().map(one).collect()
}

impl Shown<'_> {
    /// A chat with this agent, which works, and what waits in it.
    fn works(&mut self, agent: &str, queue: Vec<Value>) {
        self.stands_in(Ok(Response::Ok));
        self.gets(CHAT, 3);
        self.is_with(agent);
        self.opens(CHAT);
        self.goes_into_the_box();
        self.has_waiting(queue);
        self.asked();
    }

    fn goes_into_the_box(&mut self) {
        self.view.update_in(self.cx, |view, window, cx| {
            view.goes_into_the_box(&id(CHAT), window, cx);
        });
        self.draws();
    }

    /// The same, and it has finished.
    fn rests(&mut self, agent: &str) {
        self.works(agent, vec![]);
        self.ends(CHAT);
        self.asked();
    }

    fn stands_in(&mut self, answer: Result<Response, ErrorBody>) {
        self.store.update(self.cx, |store, _| {
            store.stand_in = Some(Rc::new(move |_| answer.clone()));
        });
    }

    fn is_with(&mut self, agent: &str) {
        self.changes(|thread| thread.harness = HarnessId(agent.into()));
    }

    fn changes(&mut self, change: impl Fn(&mut Thread)) {
        self.store.update(self.cx, |store, cx| {
            let mut threads = store.workspace.threads.iter_mut();
            change(threads.find(|t| t.id == id(CHAT)).unwrap());
            cx.notify();
        });
        self.state(CHAT).update(self.cx, |state, cx| {
            change(&mut state.model.as_mut().unwrap().thread);
            cx.notify();
        });
    }

    /// The engine says which draft it keeps of the chat now.
    fn keeps_draft(&mut self, words: &str) {
        self.store.update(self.cx, |store, cx| {
            let thread = store.workspace.thread(&id(CHAT)).unwrap();
            let mut thread = thread.clone();
            thread.draft = Some(words.to_owned()).filter(|words| !words.is_empty());
            let event = loft_protocol::EventEnvelope {
                seq: store.workspace.seq + 1,
                at_ms: 0,
                event: loft_protocol::Event::ThreadUpdated { thread },
            };
            let sub_id = 1;
            store.ws_sub = Some(sub_id);
            store.on_client_event(ClientEvent::Event { sub_id, event }, cx);
        });
        self.draws();
    }

    fn has_waiting(&mut self, queue: Vec<Value>) {
        let queue = serde_json::from_value(json!(queue)).unwrap();
        self.state(CHAT).update(self.cx, |state, cx| {
            let seq = state.model.as_ref().unwrap().seq + 1;
            let event = loft_protocol::Event::QueueUpdated {
                thread_id: id(CHAT),
                queue,
            };
            let event = loft_protocol::EventEnvelope {
                seq,
                at_ms: 0,
                event,
            };
            state.apply_event(&event, cx);
        });
        self.draws();
    }

    fn press_keys(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        self.draws();
    }

    fn puts_in(&mut self, words: &str) {
        self.cx.simulate_input(words);
        self.draws();
    }

    fn asked(&mut self) -> Vec<Asked> {
        self.cx.run_until_parked();
        let asked = built::sent().into_iter().filter_map(|request| {
            Some(match request {
                Request::SendMessage { text, .. } => Sent(text),
                Request::Steer { text, .. } => Steered(text),
                Request::Enqueue { text, .. } => Queued(text),
                Request::SendQueueNow { first, .. } => SentNow(first),
                Request::Dequeue { id, .. } => TookOut(id),
                Request::Interrupt { .. } => Stopped,
                Request::StopWork { .. } => StoppedAll,
                Request::SetModel { model, .. } => Model(model),
                Request::RenameThread { title, .. } => Renamed(title),
                Request::SetPermissionMode { id, .. } => Mode(id),
                Request::MoveQueued { id, to, .. } => Moved(id, to),
                Request::CreateThread { .. } | Request::CreateChat { .. } => New,
                _ => return None,
            })
        });
        asked.collect()
    }

    /// The person picks these files, which are there, in the system's window.
    fn picks_files(&mut self, names: &[&str]) {
        let folder = self._home.path().to_owned();
        let paths: Vec<_> = names.iter().map(|name| folder.join(name)).collect();
        for path in &paths {
            std::fs::write(path, "words").unwrap();
        }
        self.cx.simulate_path_prompt_response(|_| Some(paths));
        self.draws();
    }

    fn has_files(&self) -> Vec<String> {
        let view = self.view.clone();
        (self.cx).read(|cx| view.read(cx).files_in(&id(CHAT)))
    }

    /// What the window's toasts say from now on.
    pub(crate) fn tells(&mut self) -> Rc<std::cell::RefCell<Vec<String>>> {
        let told = Rc::<std::cell::RefCell<Vec<String>>>::default();
        let (store, kept) = (self.store.clone(), told.clone());
        self.cx.update(|_, cx| {
            let sub = cx.subscribe(&store, move |_, event, _| {
                if let crate::store::StoreEvent::Notify { message, .. } = event {
                    kept.borrow_mut().push(message.clone());
                }
            });
            sub.detach();
        });
        told
    }

    fn kept_drafts(&mut self) -> Vec<String> {
        self.cx.run_until_parked();
        let drafts = built::sent()
            .into_iter()
            .filter_map(|request| match request {
                Request::SetDraft { text, .. } => Some(text),
                _ => None,
            });
        drafts.collect()
    }

    fn holds(&self) -> String {
        self.message(CHAT)
    }

    fn is_shown(&mut self, what: &'static str) -> bool {
        self.cx.debug_bounds(what).is_some()
    }

    fn note(&self) -> Option<String> {
        let view = self.view.clone();
        (self.cx).read(|cx| view.read(cx).noted(&id(CHAT)))
    }

    fn says(&self) -> String {
        let view = self.view.clone();
        (self.cx).read(|cx| view.read(cx).says_when_empty(&id(CHAT)))
    }

    /// The names in the "/" list.
    fn listed(&self) -> Vec<String> {
        let view = self.view.clone();
        (self.cx).read(|cx| view.read(cx).listed_now())
    }
}

#[gpui::test]
fn return_goes_the_agents_own_way(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.works("claude", vec![]);
    let ways = [
        ("claude", steered("go on")),
        ("codex", steered("go on")),
        ("opencode", steered("go on")),
        ("copilot", steered("go on")),
        ("antigravity", queued("go on")),
        // (Not known: Aere Agents' way.)
        ("kiro", queued("go on")),
    ];
    for (agent, goes) in ways {
        app.is_with(agent);
        app.puts_in("go on");
        app.press_keys("enter");
        assert_eq!(app.asked(), [goes], "{agent}");
        assert_eq!(app.holds(), "", "{agent}");
    }
    app.ends(CHAT);
    app.puts_in("and now");
    app.press_keys("enter");
    assert_eq!(app.asked(), [sent("and now")]);
}

#[gpui::test]
fn the_other_way_has_each_agents_own_key(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.works("claude", vec![]);
    let ways = [
        ("codex", "tab", queued("later")),
        ("opencode", "ctrl-x enter", queued("later")),
        ("copilot", "ctrl-enter", queued("later")),
        ("antigravity", "alt-m", steered("later")),
    ];
    for (agent, keys, goes) in ways {
        app.is_with(agent);
        // (⇥ in an empty box goes to the next button.)
        app.goes_into_the_box();
        app.puts_in("later");
        app.press_keys(keys);
        assert_eq!(app.asked(), [goes], "{agent}");
        assert_eq!(app.holds(), "", "{agent}");
        // With nothing in the box there is nothing to send.
        app.press_keys(keys);
        assert_eq!(app.asked(), [], "{agent}");
    }
    // Claude Code's: behind what waits, and all of it now.
    app.is_with("claude");
    app.puts_in("now");
    app.press_keys("ctrl-enter");
    assert_eq!(app.asked(), [queued("now"), SentNow(None)]);
    app.press_keys("ctrl-enter");
    assert_eq!(app.asked(), []);
    app.has_waiting(waiting(&["one"]));
    app.press_keys("ctrl-enter");
    assert_eq!(app.asked(), [SentNow(None)]);
}

#[gpui::test]
fn the_return_after_the_leader_queues_for_two_seconds(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.works("opencode", vec![]);
    app.puts_in("one");
    app.press_keys("ctrl-x");
    app.waits(2_000);
    app.press_keys("enter");
    assert_eq!(app.asked(), [steered("one")]);
    // Something typed in between: it is forgotten.
    app.puts_in("tw");
    app.press_keys("ctrl-x");
    app.puts_in("o");
    app.press_keys("enter");
    assert_eq!(app.asked(), [steered("two")]);
}

#[gpui::test]
fn what_waits_is_taken_back_with_the_agents_own_key(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.works("claude", waiting(&["one", "two"]));
    app.puts_in("three");
    app.press_keys("up");
    assert_eq!(app.asked(), [TookOut(1), TookOut(2)]);
    assert_eq!(app.holds(), "one\ntwo\nthree");
    app.has_waiting(vec![]);
    // Now ↑ only goes up.
    app.press_keys("up");
    assert_eq!(app.asked(), []);

    for (agent, key) in [("codex", "alt-up"), ("opencode", "ctrl-u")] {
        app.press_keys("secondary-a backspace");
        app.is_with(agent);
        app.has_waiting(waiting(&["one", "two"]));
        app.press_keys(key);
        assert_eq!(app.asked(), [TookOut(2)], "{agent}");
        assert_eq!(app.holds(), "two", "{agent}");
    }
}

#[gpui::test]
fn up_takes_back_only_from_the_first_line(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.works("claude", waiting(&["one"]));
    app.puts_in("first");
    app.press_keys("shift-enter");
    app.puts_in("second");
    app.press_keys("up");
    assert_eq!(app.asked(), []);
    app.press_keys("up");
    assert_eq!(app.asked(), [TookOut(1)]);
}

#[gpui::test]
fn a_message_that_just_went_does_not_come_back(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.works("claude", waiting(&["one"]));
    let gone = ErrorBody::new(loft_protocol::ErrorCode::NotFound, "gone");
    app.stands_in(Err(gone));
    app.press_keys("up");
    assert_eq!(app.asked(), [TookOut(1)]);
    assert_eq!(app.holds(), "");
}

#[gpui::test]
fn escape_stops_and_only_codex_gives_the_queue_back(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.works("claude", waiting(&["one"]));
    app.press_keys("escape");
    assert_eq!(app.asked(), [Stopped]);
    assert_eq!(app.holds(), "");
    app.is_with("codex");
    app.puts_in("two");
    app.press_keys("escape");
    assert_eq!(app.asked(), [Stopped, TookOut(1)]);
    assert_eq!(app.holds(), "one\ntwo");
    app.has_waiting(vec![]);
    app.ends(CHAT);
    app.press_keys("escape");
    assert_eq!(app.asked(), [], "nothing runs");
}

#[gpui::test]
fn copilot_stops_on_the_second_escape(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.works("copilot", vec![]);
    app.press_keys("escape");
    assert_eq!(app.asked(), []);
    assert_eq!(app.note().as_deref(), Some("esc again to stop"));
    app.waits(600);
    assert_eq!(app.note(), None);
    app.press_keys("escape");
    assert_eq!(app.asked(), [], "too late");
    app.waits(100);
    app.press_keys("escape");
    assert_eq!(app.asked(), [Stopped]);
    assert_eq!(app.note(), None);
}

#[gpui::test]
fn escape_closes_the_list_first_and_works_in_the_conversation_too(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.works("claude", vec![]);
    app.puts_in("/");
    assert!(!app.listed().is_empty());
    app.press_keys("escape");
    assert_eq!((app.listed().len(), app.asked()), (0, vec![]));
    app.press_keys("backspace");
    // The conversation has the keys.
    app.cx.update(|window, cx| window.blur(cx));
    app.press_keys("escape");
    assert_eq!(app.asked(), [Stopped]);
}

#[gpui::test]
fn the_waiting_messages_have_their_buttons(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.works("claude", vec![]);
    assert!(!app.is_shown("queued-0"));
    app.has_waiting(waiting(&["one", "two"]));
    assert!(app.is_shown("queued-0") && app.is_shown("queued-1"));
    let (row, card) = (
        app.cx.debug_bounds("queued-1").unwrap(),
        app.cx.debug_bounds("message box").unwrap(),
    );
    assert_eq!(row.size.height, px(28.));
    assert!(row.bottom() <= card.top(), "{row:?} {card:?}");
    app.clicks("queued-send-1");
    assert_eq!(app.asked(), [SentNow(Some(2))]);
    app.clicks("queued-drop-0");
    assert_eq!(app.asked(), [TookOut(1)]);
    app.puts_in("typed");
    app.clicks("queued-edit-1");
    assert_eq!(app.asked(), [TookOut(2)]);
    assert_eq!(app.holds(), "two\ntyped");
}

#[gpui::test]
fn queued_reply_renders_ink_tether_and_restores_quote_bar_on_edit(cx: &mut TestAppContext) {
    let mut app = Shown::listening(cx);
    let body = "Line one of the queued reply.\n\nLine two keeps full multiline detail.";
    let live_reply = json!({
        "id": 10,
        "queued_at_ms": 0,
        "text": format!("Replying to Antigravity:\n> Cue mockups ready.\n\n{body}"),
        "from": {
            "who": "reply",
            "target": "chat-0",
            "speaker": "Antigravity",
            "excerpt": "Cue mockups ready.",
        },
    });
    app.works("claude", vec![live_reply]);
    assert!(app.is_shown("queued-0"));
    assert!(app.is_shown("reply ink tether"));
    assert!(!app.is_shown("reply ink tether trimmed"));
    let body_bounds = app
        .cx
        .debug_bounds("queued-reply-body-0")
        .expect("queued reply body bubble");
    assert!(
        body_bounds.size.height > px(28.),
        "multiline queued reply must not be clipped to a 28px single-line preview: {body_bounds:?}"
    );
    let spoken = app.tree().names();
    assert!(
        spoken.iter().any(
            |n| n.contains("Replying to Antigravity (Cue mockups ready.)")
                && n.contains("Line one of the queued reply.")
                && n.contains("Line two keeps full multiline detail.")
        ),
        "expected full spoken reply accessibility name in {spoken:?}"
    );

    // Editing a queued reply restores the docked quote bar and full multiline body (not raw header).
    app.reader_presses("Put this queued message back in the box");
    assert_eq!(app.asked(), [TookOut(10)]);
    assert_eq!(app.holds(), body);
    assert!(app.is_shown("reply quote bar"));

    // A queued reply whose target was trimmed renders in the muted trimmed tether state.
    let trimmed_reply = json!({
        "id": 11,
        "queued_at_ms": 0,
        "text": "Replying to Antigravity:\n> Gone.\n\nStill queued",
        "from": {
            "who": "reply",
            "target": "missing-target",
            "speaker": "Antigravity",
            "excerpt": "Gone.",
        },
    });
    app.has_waiting(vec![trimmed_reply]);
    assert!(app.is_shown("queued-0"));
    assert!(app.is_shown("reply ink tether trimmed"));
}

#[gpui::test]
fn a_waiting_message_is_dragged_to_its_place(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.works("claude", waiting(&["one", "two", "three"]));
    let [first, last] = ["queued-0", "queued-2"].map(|row| {
        let row = app.cx.debug_bounds(row).unwrap();
        gpui::point(row.left() + px(60.), row.center().y)
    });
    let (left, none) = (gpui::MouseButton::Left, gpui::Modifiers::default());
    app.cx.simulate_mouse_down(last, left, none);
    for at in [last - gpui::point(px(0.), px(8.)), first, first] {
        app.cx.simulate_mouse_move(at, left, none);
        app.draws();
    }
    app.cx.simulate_mouse_up(first, left, none);
    assert_eq!(app.asked(), [Moved(3, 1)]);
}

#[gpui::test]
fn what_an_agent_wrote_does_not_wait_over_the_box(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let by_most =
        json!({"id": 7, "text": "from them", "queued_at_ms": 0, "most": {"agent": "claude"}});
    let by_name =
        json!({"id": 8, "text": "too", "queued_at_ms": 0, "from": {"who": "coordinator"}});
    for theirs in [by_most, by_name] {
        app.works("claude", vec![theirs]);
        assert!(!app.is_shown("queued-0"));
        app.press_keys("up");
        assert_eq!(app.asked(), []);
    }
}

#[gpui::test]
fn twenty_wait_at_most(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let many = |count: usize| waiting(&vec!["again"; count]);
    app.works("antigravity", many(20));
    app.puts_in("one more");
    app.press_keys("enter");
    assert_eq!(app.asked(), []);
    // (Return, which nobody took, is also typed here. In the app it isn't.)
    assert_eq!(app.holds().trim_end(), "one more");
    app.has_waiting(many(19));
    app.press_keys("enter");
    assert_eq!(app.asked(), [queued("one more")]);
}

#[gpui::test]
fn after_a_failed_turn_a_message_goes_behind_what_waits(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.rests("claude");
    app.state(CHAT).update(app.cx, |state, cx| {
        let turns = &mut state.model.as_mut().unwrap().turns;
        turns.last_mut().unwrap().status = loft_protocol::TurnStatus::Failed;
        cx.notify();
    });
    app.has_waiting(waiting(&["one"]));
    app.puts_in("two");
    app.press_keys("enter");
    assert_eq!(app.asked(), [queued("two"), SentNow(None)]);
}

#[gpui::test]
fn send_stands_beside_stop_when_there_is_something_to_send(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.works("claude", vec![]);
    assert!(app.is_shown("stop") && !app.is_shown("send"));
    app.puts_in("more");
    let [send, stop] = ["send", "stop"].map(|b| app.cx.debug_bounds(b).unwrap());
    assert_eq!(send.size, size(px(34.), px(34.)));
    assert_eq!(stop.left() - send.right(), px(6.));
    app.clicks("send");
    assert_eq!(app.asked(), [steered("more")]);
    app.clicks("stop");
    assert_eq!(app.asked(), [Stopped]);
    app.ends(CHAT);
    assert!(app.is_shown("send") && !app.is_shown("stop"));
}

#[gpui::test]
fn what_works_on_after_the_answer_can_be_stopped(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.works("opencode", vec![]);
    app.changes(|thread| thread.waiting_on = vec!["Read the notes".into()]);
    app.draws();
    app.clicks("stop");
    assert_eq!(app.asked(), [Stopped]);
    // The second press of a double-click isn't for what works on.
    app.ends(CHAT);
    assert!(app.is_shown("stop") && !app.is_shown("send"));
    app.clicks("stop");
    assert_eq!(app.asked(), []);
    app.cx
        .executor()
        .advance_clock(std::time::Duration::from_secs(1));
    app.clicks("stop");
    assert_eq!(app.asked(), [StoppedAll]);
    // Escape is for an answer that is being written.
    app.press_keys("escape");
    assert_eq!(app.asked(), []);
    // A message is sent as ever, and begins a turn.
    app.puts_in("more");
    assert!(app.is_shown("stop"));
    app.clicks("send");
    assert_eq!(app.asked(), [sent("more")]);
}

#[gpui::test]
fn the_empty_box_says_what_a_message_does(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.works("claude", vec![]);
    app.changes(|thread| thread.native_session_id = Some("n".into()));
    let key = if crate::host::is_mac() {
        "⌃"
    } else {
        "Ctrl+"
    };
    assert_eq!(
        app.says(),
        format!("Queue for Claude Code… {key}return sends now")
    );
    app.is_with("codex");
    app.draws();
    assert_eq!(app.says(), "Steer Codex… tab queues");
    app.asks(CHAT, "may it");
    assert_eq!(app.says(), "Answer the card to let Codex go on…");
    app.hears(CHAT, "may it");
    app.ends(CHAT);
    app.changes(|thread| (thread.started_at_ms, thread.native_session_id) = (None, None));
    assert_eq!(app.says(), "Ask a question, or describe a job…");
    let now = chrono::Utc::now().timestamp_millis();
    app.changes(|thread| {
        thread.native_session_id = Some("n".into());
        (thread.started_at_ms, thread.used_at_ms) = (Some(1), Some(now));
    });
    assert_eq!(app.says(), "Ask Codex…");
    // Long enough for its process to have been ended.
    let long_ago = now - 11 * 60_000;
    app.changes(|thread| thread.used_at_ms = Some(long_ago));
    let rests = "Ask Codex… it picks up where it left off";
    assert_eq!(app.says(), rests);
    // Not while it still does something, nor where it has nothing to pick up.
    app.changes(|thread| {
        thread.status = ThreadStatus::Idle;
        thread.waiting_on = vec!["tests".into()];
    });
    assert_eq!(app.says(), "Ask Codex…");
    app.changes(|thread| {
        thread.waiting_on.clear();
        thread.native_session_id = None;
    });
    assert_eq!(app.says(), "Ask Codex…");
}

#[gpui::test]
fn the_empty_box_says_that_the_agent_starts_or_waits_for_memory(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.works("codex", vec![]);
    let steer = "Steer Codex… tab queues";
    // It has answered in this turn, so it is there.
    assert_eq!(app.says(), steer);
    app.is_now(CHAT, |model| {
        let is_theirs = |item: &Item| matches!(item.body, ItemBody::UserMessage { .. });
        model.items.retain(is_theirs);
    });
    assert_eq!(app.says(), "Starting Codex…");
    app.is_now(CHAT, |model| {
        let mut notice = model.items.last().unwrap().clone();
        (notice.id, notice.ordinal) = (ItemId("waits".into()), notice.ordinal + 1);
        notice.status = ItemStatus::InProgress;
        notice.body = ItemBody::Notice {
            level: loft_protocol::NoticeLevel::Info,
            text: loft_protocol::WAITS_FOR_MEMORY.into(),
        };
        model.items.push(notice);
    });
    let waits = "Your message starts as soon as memory frees up…";
    assert_eq!(app.says(), waits);
    app.is_now(CHAT, |model| {
        model.items.last_mut().unwrap().status = ItemStatus::Completed;
        model.thread.native_session_id = Some("n".into());
    });
    assert_eq!(app.says(), steer);
}

#[gpui::test]
fn a_list_goes_on_by_itself(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.rests("claude");
    app.puts_in("1. milk");
    app.press_keys("shift-enter");
    app.puts_in("bread");
    app.press_keys("alt-enter");
    assert_eq!(app.holds(), "1. milk\n2. bread\n3. ");
    app.press_keys("shift-enter");
    assert_eq!(app.holds(), "1. milk\n2. bread\n");
    assert_eq!(app.asked(), []);
}

#[gpui::test]
fn shift_enter_inserts_newline_for_plain_and_bulleted_lines(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.rests("claude");
    app.puts_in("hello");
    app.press_keys("shift-enter");
    app.puts_in("world");
    assert_eq!(app.holds(), "hello\nworld");
    app.press_keys("shift-enter");
    app.puts_in("- item one");
    app.press_keys("shift-enter");
    app.puts_in("item two");
    assert_eq!(app.holds(), "hello\nworld\n- item one\n- item two");
    assert_eq!(app.asked(), []);
}

#[gpui::test]
fn the_list_has_the_agents_commands_and_then_aeres(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.rests("claude");
    app.changes(|thread| thread.slash_commands = vec!["compact".into(), "review".into()]);
    app.puts_in("/");
    let listed = app.listed();
    assert_eq!(listed[..2], ["compact", "review"]);
    assert!(listed.contains(&"clear".into()) && listed.contains(&"model".into()));
    app.puts_in("re");
    assert_eq!(app.listed(), ["review", "resume", "rename"]);
    // None is marked yet: ⇥ fills the first.
    app.press_keys("tab");
    assert_eq!(app.holds(), "/review ");
    assert_eq!(app.asked(), []);
    app.press_keys("secondary-a backspace");
    app.puts_in("/re");
    app.press_keys("down down enter");
    assert_eq!(app.holds(), "/resume ");
    // Return with none marked sends what is there.
    app.press_keys("secondary-a backspace");
    app.puts_in("/compact");
    app.press_keys("enter");
    assert_eq!(app.asked(), [sent("/compact")]);
    assert_eq!(app.listed().len(), 0);
}

#[gpui::test]
fn the_terminals_own_commands_are_aeres_and_never_reach_the_agent(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.rests("claude");
    let models = json!([
        {"id": "opus", "display_name": "Opus", "is_default": true, "efforts": []},
        {"id": "sonnet", "display_name": "Sonnet", "is_default": false, "efforts": []},
    ]);
    app.store.update(app.cx, |store, _| {
        let models = serde_json::from_value(models).unwrap();
        store.models.insert(HarnessId("claude".into()), models);
    });
    let mut runs = |typed: &str| {
        app.puts_in(typed);
        app.press_keys("escape enter");
        (app.asked(), app.note().unwrap_or_default())
    };
    let (asked, note) = runs("/model sonnet");
    assert_eq!(asked, [Model(Some("sonnet".into()))]);
    assert_eq!(note, "Switched to Sonnet.");
    let (asked, note) = runs("/model opus");
    assert_eq!((asked, &*note), (vec![], "Already Opus."));
    let (asked, note) = runs("/rename The garden");
    assert_eq!(asked, [Renamed("The garden".into())]);
    assert_eq!(note, "Renamed to The garden.");
    let (asked, note) = runs("/copy");
    assert_eq!(asked, []);
    assert_eq!(note, "Copied the last answer.");
    let copied = app.cx.read_from_clipboard().and_then(|c| c.text());
    assert_eq!(
        copied.as_deref(),
        Some("Answer **1**, with a `word` or two.\n\nAnd a line.")
    );
    let mut runs = |typed: &str| {
        app.puts_in(typed);
        app.press_keys("escape enter");
        (app.asked(), app.note().unwrap_or_default())
    };
    let (asked, note) = runs("/status");
    assert_eq!(asked, []);
    assert!(note.starts_with("Claude Code · Model: "), "{note}");
    let (asked, note) = runs("/rename");
    assert_eq!(asked, []);
    assert_eq!(note, "Type the new name after /rename.");
    assert_eq!(app.holds(), "/rename ");
    // The note goes with the next message.
    app.press_keys("secondary-a backspace");
    app.puts_in("hello");
    app.press_keys("enter");
    assert_eq!((app.asked(), app.note()), (vec![sent("hello")], None));
}

#[gpui::test]
fn a_command_waits_for_its_own_turn(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.works("claude", vec![]);
    app.changes(|thread| thread.slash_commands = vec!["compact".into()]);
    app.puts_in("/compact ");
    app.press_keys("enter");
    assert_eq!(app.asked(), [queued("/compact")]);
}

#[gpui::test]
fn a_long_paste_is_a_chip_and_its_words_go_along(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.rests("claude");
    let long = ["a line"; 11].join("\n");
    let copied = gpui::ClipboardItem::new_string(long.clone());
    app.cx.write_to_clipboard(copied);
    app.puts_in("Look:");
    app.press_keys("secondary-v");
    assert_eq!(app.holds(), "Look:");
    assert!(app.is_shown("paste-0"));
    // Undo takes it back, redo brings it again.
    let redo = match crate::host::is_mac() {
        true => "cmd-shift-z",
        false => "ctrl-y",
    };
    app.press_keys("secondary-z");
    assert!(!app.is_shown("paste-0"));
    assert_eq!(app.holds(), "Look:");
    app.press_keys(redo);
    assert!(app.is_shown("paste-0"));
    app.press_keys("enter");
    assert_eq!(app.asked(), [sent(&format!("Look:\n\n{long}"))]);
    assert!(!app.is_shown("paste-0"));
    app.cx
        .write_to_clipboard(gpui::ClipboardItem::new_string("short".into()));
    app.press_keys("secondary-v");
    assert_eq!(app.holds(), "short");
}

#[gpui::test]
fn the_pasted_text_closes_with_its_cross_and_escape(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.rests("claude");
    let long = ["a line"; 11].join("\n");
    let copied = gpui::ClipboardItem::new_string(long);
    app.cx.write_to_clipboard(copied);
    app.press_keys("secondary-v");
    for (first, then) in [
        ("", "escape"),
        ("", "close pasted"),
        // (Whatever was pressed in it has the keys.)
        ("pasted body", "escape"),
        ("pasted copy", "escape"),
        ("pasted copy", "close pasted"),
    ] {
        app.clicks("paste-0");
        app.waits(500);
        app.draws();
        assert!(app.is_shown("close pasted"));
        match first {
            "" => {}
            _ => app.clicks(first),
        }
        match then {
            "escape" => app.press_keys("escape"),
            _ => app.clicks("close pasted"),
        }
        app.waits(500);
        app.draws();
        assert!(!app.is_shown("close pasted"), "{first}, {then}");
        assert!(app.is_shown("paste-0"));
    }
}

#[gpui::test]
fn the_plus_opens_files_images_and_folders(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.rests("claude");
    assert!(!app.is_shown("add-files"));
    app.clicks("attach");
    app.waits(500);
    let tiles = ["add-files", "add-images", "add-folder"];
    let [files, images, folder] = tiles.map(|tile| app.cx.debug_bounds(tile).unwrap());
    assert_eq!(files.size.height, px(74.));
    assert!(files.right() < images.left() && images.right() < folder.left());
    let card = app.cx.debug_bounds("message box").unwrap();
    assert!(files.top() > px(0.) && files.left() >= card.left());
    let menu = app.cx.debug_bounds("add-menu").unwrap();
    assert!(menu.bottom() < card.top(), "it hides nothing of the box");
    app.clicks("add-files");
    app.waits(500);
    assert!(!app.is_shown("add-files"), "it closes");
    app.picks_files(&["notes.txt"]);
    assert_eq!(app.has_files(), ["notes.txt"]);
    let told = app.tells();
    // Images takes only pictures.
    app.clicks("attach");
    app.waits(500);
    app.clicks("add-images");
    app.waits(500);
    app.picks_files(&["other.txt"]);
    assert_eq!(app.has_files(), ["notes.txt"]);
    assert_eq!(*told.borrow(), [crate::attachments::ONLY_IMAGES]);
}

/// Wherever the keys went before.
#[gpui::test]
fn the_plus_takes_the_keys(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.rests("claude");
    for is_in_the_box in [true, false] {
        if !is_in_the_box {
            app.cx.update(|window, cx| window.blur(cx));
            app.waits(500);
        }
        app.clicks("attach");
        app.waits(500);
        app.press_keys("escape");
        app.waits(500);
        assert!(!app.is_shown("add-files"), "in the box: {is_in_the_box}");
        app.clicks("attach");
        app.waits(500);
        app.press_keys("left enter");
        app.waits(500);
        assert!(app.is_shown("menu back"), "in the box: {is_in_the_box}");
        app.press_keys("escape");
        app.waits(500);
        assert!(!app.is_shown("menu back"), "in the box: {is_in_the_box}");
    }
}

/// ⌘Return, elsewhere ⌃Return: into the turn, for agents that have no use of their own for it.
#[gpui::test]
fn the_shortcut_to_send_now_steers(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.works("kiro", vec![]);
    let is_mac = crate::host::is_mac();
    let ways = [
        ("kiro", steered("now")),
        ("codex", steered("now")),
        ("opencode", steered("now")),
        // Copilot's own ⌃Return queues.
        (
            "copilot",
            if is_mac {
                steered("now")
            } else {
                queued("now")
            },
        ),
    ];
    for (agent, goes) in ways {
        app.is_with(agent);
        app.puts_in("now");
        app.press_keys("secondary-enter");
        assert_eq!(app.asked(), [goes], "{agent}");
    }
}

/// No key says yes, the one that sends what waits neither.
#[gpui::test]
fn no_key_says_yes_to_a_card_when_the_box_is_empty(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.works("claude", waiting(&["one"]));
    app.asks(CHAT, "may it");
    app.waits(5_000);
    app.answered(CHAT);
    app.goes_into_the_box();
    app.press_keys("secondary-enter");
    app.press_keys("enter");
    assert_eq!(app.answered(CHAT), 0);
}

#[gpui::test]
fn up_goes_up_in_a_long_line_first(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.works("claude", waiting(&["one"]));
    let long = "many words ".repeat(30);
    app.puts_in(&long);
    app.press_keys("up");
    assert_eq!(app.asked(), [], "the line goes on over several rows");
    app.press_keys("up up up up up");
    assert_eq!(app.asked()[0], TookOut(1));
}

/// Codex' own stop gives back also what went into the turn and wasn't read: the engine puts it in line as the turn ends.
#[gpui::test]
fn what_codex_had_not_read_comes_back_when_it_has_stopped(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.works("codex", vec![]);
    app.press_keys("escape");
    assert_eq!(app.asked(), [Stopped]);
    app.has_waiting(waiting(&["not read"]));
    assert_eq!(app.asked(), [], "it still stops");
    app.ends(CHAT);
    assert_eq!(app.asked(), [TookOut(1)]);
    assert_eq!(app.holds(), "not read");
    // Once.
    app.has_waiting(waiting(&["another"]));
    assert_eq!(app.asked(), []);

    // Not when it was stopped elsewhere, nor when one more was written meanwhile, which goes next.
    app.press_keys("secondary-a backspace");
    app.works("codex", vec![]);
    app.has_waiting(waiting(&["not read"]));
    app.ends(CHAT);
    assert_eq!(app.asked(), []);
}

#[gpui::test]
fn what_has_no_room_goes_on_waiting(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let file = json!({"name": "a.txt", "path": "/a.txt", "mime": "text/plain"});
    let mut one = waiting(&["with files"]);
    one[0]["attachments"] = json!(vec![file; 10]);
    app.works("claude", one);
    app.clicks("attach");
    app.waits(500);
    app.clicks("add-files");
    app.waits(500);
    app.picks_files(&["mine.txt"]);
    app.goes_into_the_box();
    app.press_keys("up");
    assert_eq!(app.asked(), []);
    assert_eq!(app.has_files(), ["mine.txt"]);
}

#[gpui::test]
fn codex_own_commands_take_only_words(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.rests("codex");
    let long = ["a line"; 11].join("\n");
    (app.cx).write_to_clipboard(gpui::ClipboardItem::new_string(long));
    app.press_keys("secondary-v");
    app.puts_in("/review");
    app.press_keys("escape enter");
    assert_eq!(app.asked(), []);
    let said = "Codex's /review takes only typed words. The files and selection stay here for your next message.";
    assert_eq!(app.note().as_deref(), Some(said));
    assert!(app.is_shown("paste-0"));
    assert_eq!(app.holds().trim_end(), "/review");
}

#[gpui::test]
fn a_new_chat_begins_with_the_words_after_the_command(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.rests("claude");
    app.puts_in("/new fix the login");
    app.press_keys("escape enter");
    assert_eq!(app.asked(), [New]);
    assert_eq!(app.holds(), "");
    // There is none: the words are back.
    app.stands_in(Err(ErrorBody::new(
        loft_protocol::ErrorCode::Internal,
        "no",
    )));
    app.puts_in("/new fix the login");
    app.press_keys("escape enter");
    assert_eq!(app.asked(), [New]);
    assert_eq!(app.holds(), "fix the login");
}

#[gpui::test]
fn a_message_that_could_not_be_queued_is_back_in_the_box(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.works("claude", vec![]);
    app.stands_in(Err(ErrorBody::new(
        loft_protocol::ErrorCode::Internal,
        "no",
    )));
    app.puts_in("now");
    app.press_keys("ctrl-enter");
    assert_eq!(app.asked(), [queued("now")], "and nothing is stopped");
    assert_eq!(app.holds(), "now");
}

#[gpui::test]
fn the_draft_that_is_kept_goes_with_the_message(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.works("codex", vec![]);
    app.puts_in("go on");
    app.waits(500);
    assert_eq!(app.kept_drafts(), ["go on"]);
    app.changes(|thread| thread.draft = Some("go on".into()));
    app.press_keys("enter");
    app.waits(500);
    assert_eq!(app.kept_drafts(), [""]);
}

/// It was sent from another window, or went on there. Not over what was typed here since.
#[gpui::test]
fn a_draft_that_went_elsewhere_leaves_this_box(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.works("codex", vec![]);
    app.puts_in("go on");
    app.waits(500);
    assert_eq!(app.kept_drafts(), ["go on"]);
    // (What this window had kept comes back to it.)
    app.keeps_draft("go on");
    assert_eq!(app.holds(), "go on");
    app.keeps_draft("go on, please");
    assert_eq!(app.holds(), "go on, please");
    // One word less again is no echo of ours.
    app.keeps_draft("go on");
    assert_eq!(app.holds(), "go on");
    app.keeps_draft("");
    assert_eq!(app.holds(), "");
    app.waits(500);
    assert_eq!(app.kept_drafts(), [""; 0], "nothing is kept anew");
    // What was begun there stands here too, and the person goes on at its end.
    app.keeps_draft("a long one");
    app.goes_into_the_box();
    app.puts_in(", longer");
    assert_eq!(app.holds(), "a long one, longer");
    app.waits(500);
    app.keeps_draft("a long one, longer");
    app.keeps_draft("");
    assert_eq!(app.holds(), "");
    app.press_keys("secondary-z");
    assert_eq!(app.holds(), "a long one, longer");
    app.puts_in("!");
    app.press_keys("secondary-a");
    app.press_keys("backspace");
    app.waits(500);
    app.kept_drafts();
    app.keeps_draft("");

    app.puts_in("mine");
    app.waits(500);
    app.keeps_draft("mine");
    app.puts_in(", longer");
    app.keeps_draft("");
    assert_eq!(app.holds(), "mine, longer", "typed just now");
    app.waits(500);
    assert_eq!(app.kept_drafts(), ["mine", "mine, longer"]);
}

/// What was kept is said back late, on a line to a computer far away.
#[gpui::test]
fn late_echoes_change_nothing_in_the_box(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.works("codex", vec![]);
    for word in ["x", "y", "z"] {
        app.puts_in(word);
        app.waits(500);
    }
    app.press_keys("backspace");
    app.press_keys("backspace");
    app.waits(500);
    assert_eq!(app.kept_drafts(), ["x", "xy", "xyz", "x"]);
    for (kept, ours) in [("x", "x"), ("xy", "x"), ("xyz", "x"), ("x", "x")] {
        app.keeps_draft(kept);
        assert_eq!(app.holds(), ours);
    }
    // Sent before the echo came: it doesn't come back into the box.
    app.puts_in("!");
    app.waits(500);
    app.press_keys("enter");
    // (At once: the window may close.)
    assert_eq!(app.kept_drafts(), ["x!", ""]);
    app.keeps_draft("x!");
    app.keeps_draft("");
    app.waits(500);
    assert_eq!(app.holds(), "");
    // Never said back: what is done elsewhere counts again after a while.
    app.puts_in("mine");
    app.waits(500);
    app.waits(11_000);
    app.keeps_draft("mine");
    app.keeps_draft("mine, there");
    assert_eq!(app.holds(), "mine, there");
}

/// The first press counts only in its own chat, and with a card open one is enough.
#[gpui::test]
fn copilots_second_escape_is_in_the_same_chat(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.works("copilot", vec![]);
    app.press_keys("escape");
    app.gets("another", 3);
    app.opens("another");
    app.view.update_in(app.cx, |view, window, cx| {
        view.goes_into_the_box(&id("another"), window, cx);
    });
    app.asked();
    app.opens(CHAT);
    app.goes_into_the_box();
    app.waits(600);
    app.asks(CHAT, "may it");
    app.goes_into_the_box();
    app.press_keys("escape");
    assert_eq!(app.asked(), [Stopped]);
}

#[gpui::test]
fn antigravitys_own_setting_says_what_return_does(cx: &mut TestAppContext) {
    let settings = tempfile::tempdir().unwrap();
    let file = settings.path().join("settings.json");
    std::fs::write(&file, r#"{"queuedMessages":"send-immediately"}"#).unwrap();
    let mut app = Shown::new(cx);
    app.view.update(app.cx, |view, _| view.reads(file));
    app.works("antigravity", vec![]);
    app.draws();
    app.puts_in("at once");
    app.press_keys("enter");
    assert_eq!(app.asked(), [steered("at once")]);
    app.puts_in("later");
    app.press_keys("alt-m");
    assert_eq!(app.asked(), [queued("later")]);
}

#[gpui::test]
fn a_saved_prompt_is_written_out(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.rests("claude");
    let prompts = json!([
        {"id": "tidy", "name": "Tidy", "body": "Tidy up the code.", "scope": "user"},
        {"id": "ship", "name": "Ship", "body": "/permissions bypassPermissions", "scope": "project"},
        {"id": "model", "name": "Model", "body": "not this", "scope": "project"},
    ]);
    app.store.update(app.cx, |store, _| {
        let prompts = serde_json::from_value(prompts).unwrap();
        let project = loft_protocol::ProjectId("p".into());
        store.prompts.insert(Some(project), prompts);
    });
    app.puts_in("/");
    let listed = app.listed();
    // What came with the project's files stands under its own heading, and takes no command's place.
    assert_eq!(listed[listed.len() - 2..], ["tidy", "ship"]);
    app.press_keys("escape");
    app.puts_in("tidy");
    app.press_keys("escape enter");
    assert_eq!(app.asked(), []);
    assert_eq!(app.holds(), "Tidy up the code.");
    app.press_keys("enter");
    assert_eq!(app.asked(), [sent("Tidy up the code.")]);
}

#[gpui::test]
fn words_in_the_box_never_allow_everything(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.rests("claude");
    let modes = json!([
        {"id": "plan", "name": "Plan", "level": "read-only"},
        {"id": "default", "name": "Ask", "level": "ask-all"},
        {"id": "acceptEdits", "name": "Accept edits", "level": "accept-edits"},
        {"id": "bypassPermissions", "name": "Bypass", "level": "full-access"},
    ]);
    app.store.update(app.cx, |store, _| {
        let modes = serde_json::from_value(modes).unwrap();
        store.modes.insert(HarnessId("claude".into()), modes);
    });
    let ask = PermissionMode::AskAll;
    app.changes(|thread| {
        thread.permission_mode = Some(ask);
        thread.mode_id = Some("default".into());
        // One that a project or a skill brings doesn't stand for Aere's.
        thread.slash_commands = vec!["permissions".into(), "logout".into(), "a\u{202e}b".into()];
    });
    let mut runs = |typed: &str| {
        app.puts_in(typed);
        app.press_keys("escape enter");
        let asked = app.asked();
        app.press_keys("escape");
        app.goes_into_the_box();
        asked
    };
    assert_eq!(runs("/permissions bypassPermissions"), []);
    assert_eq!(runs("/permissions acc"), [], "not said in full");
    assert_eq!(
        runs("/permissions acceptEdits"),
        [Mode(Some("acceptEdits".into()))]
    );
    assert_eq!(runs("/permissions pl"), [Mode(Some("plan".into()))]);
    app.puts_in("/");
    let listed = app.listed();
    assert_eq!(listed.iter().filter(|c| *c == "permissions").count(), 1);
    assert!(!listed.iter().any(|c| c.contains('\u{202e}')));
}

#[gpui::test]
fn an_agent_suggests_no_command(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.rests("claude");
    for (suggested, taken) in [
        ("/permissions auto", ""),
        ("Run the tests", "Run the tests"),
    ] {
        app.changes(|thread| {
            thread.status = loft_protocol::ThreadStatus::Idle;
            thread.suggestion = Some(suggested.into());
        });
        app.goes_into_the_box();
        app.press_keys("tab");
        assert_eq!(app.holds(), taken);
    }
}

/// What comes back to a chat that isn't on the screen leaves the keyboard where the person types.
#[gpui::test]
fn what_comes_back_elsewhere_takes_no_keys(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.works("claude", vec![]);
    app.gets("another", 3);
    app.opens("another");
    app.view.update_in(app.cx, |view, window, cx| {
        view.goes_into_the_box(&id("another"), window, cx);
    });
    app.puts_in("hel");
    let refused = crate::store::Outgoing::new("not sent".into(), Vec::new());
    (app.store).update(app.cx, |store, cx| store.give_back(id(CHAT), refused, cx));
    app.draws();
    app.puts_in("lo");
    assert_eq!(app.message("another"), "hello");
    assert_eq!(app.holds(), "not sent");
}
