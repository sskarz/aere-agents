// Changed for Aere Agents: new here.
//! The message box in the whole window: its keys while an agent works, what waits over it, the "/" list and its commands.
//! What reaches the engine is looked at, by a stand-in that says yes to everything.

use super::*;
use loft_protocol::Request;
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
    Model(Option<String>),
    Renamed(String),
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

    fn keys(&mut self, keys: &str) {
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
                Request::SetModel { model, .. } => Model(model),
                Request::RenameThread { title, .. } => Renamed(title),
                _ => return None,
            })
        });
        asked.collect()
    }

    fn holds(&self) -> String {
        self.message(CHAT)
    }

    fn shows(&mut self, what: &'static str) -> bool {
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
        // (Not known: agentloft's way.)
        ("kiro", queued("go on")),
    ];
    for (agent, goes) in ways {
        app.is_with(agent);
        app.puts_in("go on");
        app.keys("enter");
        assert_eq!(app.asked(), [goes], "{agent}");
        assert_eq!(app.holds(), "", "{agent}");
    }
    app.ends(CHAT);
    app.puts_in("and now");
    app.keys("enter");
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
        app.keys(keys);
        assert_eq!(app.asked(), [goes], "{agent}");
        assert_eq!(app.holds(), "", "{agent}");
        // With nothing in the box there is nothing to send.
        app.keys(keys);
        assert_eq!(app.asked(), [], "{agent}");
    }
    // Claude Code's: behind what waits, and all of it now.
    app.is_with("claude");
    app.puts_in("now");
    app.keys("ctrl-enter");
    assert_eq!(app.asked(), [queued("now"), SentNow(None)]);
    app.keys("ctrl-enter");
    assert_eq!(app.asked(), []);
    app.has_waiting(waiting(&["one"]));
    app.keys("ctrl-enter");
    assert_eq!(app.asked(), [SentNow(None)]);
}

#[gpui::test]
fn the_return_after_the_leader_queues_for_two_seconds(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.works("opencode", vec![]);
    app.puts_in("one");
    app.keys("ctrl-x");
    app.waits(2_000);
    app.keys("enter");
    assert_eq!(app.asked(), [steered("one")]);
    // Something typed in between: it is forgotten.
    app.puts_in("tw");
    app.keys("ctrl-x");
    app.puts_in("o");
    app.keys("enter");
    assert_eq!(app.asked(), [steered("two")]);
}

#[gpui::test]
fn what_waits_is_taken_back_with_the_agents_own_key(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.works("claude", waiting(&["one", "two"]));
    app.puts_in("three");
    app.keys("up");
    assert_eq!(app.asked(), [TookOut(1), TookOut(2)]);
    assert_eq!(app.holds(), "one\ntwo\nthree");
    app.has_waiting(vec![]);
    // Now ↑ only goes up.
    app.keys("up");
    assert_eq!(app.asked(), []);

    for (agent, key) in [("codex", "alt-up"), ("opencode", "ctrl-u")] {
        app.keys("ctrl-a backspace");
        app.is_with(agent);
        app.has_waiting(waiting(&["one", "two"]));
        app.keys(key);
        assert_eq!(app.asked(), [TookOut(2)], "{agent}");
        assert_eq!(app.holds(), "two", "{agent}");
    }
}

#[gpui::test]
fn up_takes_back_only_from_the_first_line(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.works("claude", waiting(&["one"]));
    app.puts_in("first");
    app.keys("shift-enter");
    app.puts_in("second");
    app.keys("up");
    assert_eq!(app.asked(), []);
    app.keys("up");
    assert_eq!(app.asked(), [TookOut(1)]);
}

#[gpui::test]
fn a_message_that_just_went_does_not_come_back(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.works("claude", waiting(&["one"]));
    let gone = ErrorBody::new(loft_protocol::ErrorCode::NotFound, "gone");
    app.stands_in(Err(gone));
    app.keys("up");
    assert_eq!(app.asked(), [TookOut(1)]);
    assert_eq!(app.holds(), "");
}

#[gpui::test]
fn escape_stops_and_only_codex_gives_the_queue_back(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.works("claude", waiting(&["one"]));
    app.keys("escape");
    assert_eq!(app.asked(), [Stopped]);
    assert_eq!(app.holds(), "");
    app.is_with("codex");
    app.puts_in("two");
    app.keys("escape");
    assert_eq!(app.asked(), [Stopped, TookOut(1)]);
    assert_eq!(app.holds(), "one\ntwo");
    app.ends(CHAT);
    app.keys("escape");
    assert_eq!(app.asked(), [], "nothing runs");
}

#[gpui::test]
fn copilot_stops_on_the_second_escape(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.works("copilot", vec![]);
    app.keys("escape");
    assert_eq!(app.asked(), []);
    assert_eq!(app.note().as_deref(), Some("esc again to stop"));
    app.waits(600);
    assert_eq!(app.note(), None);
    app.keys("escape");
    assert_eq!(app.asked(), [], "too late");
    app.waits(100);
    app.keys("escape");
    assert_eq!(app.asked(), [Stopped]);
    assert_eq!(app.note(), None);
}

#[gpui::test]
fn escape_closes_the_list_first_and_works_in_the_conversation_too(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.works("claude", vec![]);
    app.puts_in("/");
    assert!(!app.listed().is_empty());
    app.keys("escape");
    assert_eq!((app.listed().len(), app.asked()), (0, vec![]));
    app.keys("backspace");
    // The conversation has the keys.
    app.cx.update(|window, cx| window.blur(cx));
    app.keys("escape");
    assert_eq!(app.asked(), [Stopped]);
}

#[gpui::test]
fn the_waiting_messages_have_their_buttons(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.works("claude", vec![]);
    assert!(!app.shows("queued-0"));
    app.has_waiting(waiting(&["one", "two"]));
    assert!(app.shows("queued-0") && app.shows("queued-1"));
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
fn what_an_agent_wrote_does_not_wait_over_the_box(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let theirs =
        json!({"id": 7, "text": "from them", "queued_at_ms": 0, "most": {"agent": "claude"}});
    app.works("claude", vec![theirs]);
    assert!(!app.shows("queued-0"));
    app.keys("up");
    assert_eq!(app.asked(), []);
}

#[gpui::test]
fn twenty_wait_at_most(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let many = |count: usize| waiting(&vec!["again"; count]);
    app.works("antigravity", many(20));
    app.puts_in("one more");
    app.keys("enter");
    assert_eq!(app.asked(), []);
    assert_eq!(app.holds().trim_end(), "one more");
    app.has_waiting(many(19));
    app.keys("enter");
    assert_eq!(app.asked(), [queued("one more")]);
}

#[gpui::test]
fn after_a_failed_turn_a_message_goes_behind_what_waits(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.rests("claude");
    app.has_waiting(waiting(&["one"]));
    app.puts_in("two");
    app.keys("enter");
    assert_eq!(app.asked(), [queued("two"), SentNow(None)]);
}

#[gpui::test]
fn send_stands_beside_stop_when_there_is_something_to_send(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.works("claude", vec![]);
    assert!(app.shows("stop") && !app.shows("send"));
    app.puts_in("more");
    let [send, stop] = ["send", "stop"].map(|b| app.cx.debug_bounds(b).unwrap());
    assert_eq!(send.size, size(px(34.), px(34.)));
    assert_eq!(stop.left() - send.right(), px(6.));
    app.clicks("send");
    assert_eq!(app.asked(), [steered("more")]);
    app.clicks("stop");
    assert_eq!(app.asked(), [Stopped]);
    app.ends(CHAT);
    assert!(app.shows("send") && !app.shows("stop"));
}

#[gpui::test]
fn the_empty_box_says_what_a_message_does(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.works("claude", vec![]);
    assert_eq!(app.says(), "Queue for Claude Code… ⌃return sends now");
    app.is_with("codex");
    app.draws();
    assert_eq!(app.says(), "Steer Codex… tab queues");
    app.asks(CHAT, "may it");
    assert_eq!(app.says(), "Answer the card to let Codex go on…");
    app.hears(CHAT, "may it");
    app.ends(CHAT);
    assert_eq!(app.says(), "Ask Codex…");
}

#[gpui::test]
fn a_list_goes_on_by_itself(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.rests("claude");
    app.puts_in("1. milk");
    app.keys("shift-enter");
    app.puts_in("bread");
    app.keys("alt-enter");
    assert_eq!(app.holds(), "1. milk\n2. bread\n3. ");
    app.keys("shift-enter");
    assert_eq!(app.holds(), "1. milk\n2. bread\n");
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
    app.keys("tab");
    assert_eq!(app.holds(), "/review ");
    assert_eq!(app.asked(), []);
    app.keys("ctrl-a backspace");
    app.puts_in("/re");
    app.keys("down down enter");
    assert_eq!(app.holds(), "/resume ");
    // Return with none marked sends what is there.
    app.keys("ctrl-a backspace");
    app.puts_in("/compact");
    app.keys("enter");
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
        app.keys("escape enter");
        (app.asked(), app.note().unwrap_or_default())
    };
    let (asked, note) = runs("/model sonnet");
    assert_eq!(asked, [Model(Some("sonnet".into()))]);
    assert_eq!(note, "Switched to Sonnet.");
    let (asked, note) = runs("/model opus");
    assert!(asked.is_empty() || asked == [Model(None)], "{asked:?}");
    assert!(note.ends_with("Opus."), "{note}");
    let (asked, note) = runs("/rename The garden");
    assert_eq!(asked, [Renamed("The garden".into())]);
    assert_eq!(note, "Renamed to The garden.");
    let (asked, note) = runs("/copy");
    assert_eq!(asked, []);
    assert_eq!(note, "Copied the last answer.");
    let (asked, note) = runs("/status");
    assert_eq!(asked, []);
    assert!(note.starts_with("Claude Code · Model: "), "{note}");
    let (asked, note) = runs("/rename");
    assert_eq!(asked, []);
    assert_eq!(note, "Type the new name after /rename.");
    assert_eq!(app.holds(), "/rename ");
    // The note goes with the next message.
    app.keys("ctrl-a backspace");
    app.puts_in("hello");
    app.keys("enter");
    assert_eq!((app.asked(), app.note()), (vec![sent("hello")], None));
}

#[gpui::test]
fn a_command_waits_for_its_own_turn(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.works("claude", vec![]);
    app.changes(|thread| thread.slash_commands = vec!["compact".into()]);
    app.puts_in("/compact ");
    app.keys("enter");
    assert_eq!(app.asked(), [queued("/compact")]);
}

#[gpui::test]
fn a_long_paste_is_a_chip_and_its_words_go_along(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.rests("claude");
    let long = vec!["a line"; 11].join("\n");
    let copied = gpui::ClipboardItem::new_string(long.clone());
    app.cx.write_to_clipboard(copied);
    app.puts_in("Look:");
    app.keys("ctrl-v");
    assert_eq!(app.holds(), "Look:");
    assert!(app.shows("paste-0"));
    // Undo takes it back, redo brings it again.
    app.keys("ctrl-z");
    assert!(!app.shows("paste-0"));
    assert_eq!(app.holds(), "Look:");
    app.keys("ctrl-y");
    assert!(app.shows("paste-0"));
    app.keys("enter");
    assert_eq!(app.asked(), [sent(&format!("Look:\n\n{long}"))]);
    assert!(!app.shows("paste-0"));
    app.cx
        .write_to_clipboard(gpui::ClipboardItem::new_string("short".into()));
    app.keys("ctrl-v");
    assert_eq!(app.holds(), "short");
}

#[gpui::test]
fn the_plus_opens_files_and_photos(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.rests("claude");
    assert!(!app.shows("add-files"));
    app.clicks("attach");
    app.waits(500);
    let [files, photos] =
        ["add-files", "add-photos"].map(|tile| app.cx.debug_bounds(tile).unwrap());
    assert_eq!(files.size, size(px(70.), px(52.)));
    assert_eq!(files.right(), photos.left());
    let card = app.cx.debug_bounds("message box").unwrap();
    assert!(files.top() > px(0.) && files.left() >= card.left());
    app.clicks("add-files");
    app.waits(500);
    assert!(!app.shows("add-files"), "it closes");
}
