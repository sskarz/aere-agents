// Changed for Aere Agents: new here.
//! What takes the whole window to see: with its own store, but no engine behind it.
//!
//! An approval takes no press that was meant for what was there before it.
//!
//! A long chat opens and switches at once: only the rows on the screen are built, nothing is built twice, and nothing for a chat nobody sees.
//! Counts, not times.

#[path = "workspace/deleting_tests.rs"]
mod deleting;
#[path = "workspace/extras_tests.rs"]
mod extras;
#[path = "workspace/frame_tests.rs"]
mod frame;
#[path = "workspace/keys_tests.rs"]
mod keys;
#[path = "workspace/machines_tests.rs"]
mod machines;
#[path = "workspace/box_window_tests.rs"]
mod message_box;
#[path = "project/window_tests.rs"]
mod project;
#[path = "reader/window_tests.rs"]
mod reader;
#[path = "workspace/sidebar_tests.rs"]
mod sidebar;

use super::*;
use crate::items::built;
use crate::workspace::WorkspaceView;
use aere_cue::{Picture, State};
use gpui::{TestAppContext, VisualTestContext, px, size};
use loft_protocol::DeltaChannel;
use serde_json::{Value, json};

const LONG: usize = 5_000;
/// Not that long, but longer than the screen, with as many ticks beside it as there is room for.
const SHORT: usize = 600;

struct Shown<'a> {
    _home: tempfile::TempDir,
    _runtime: tokio::runtime::Runtime,
    store: Entity<AppStore>,
    view: Entity<WorkspaceView>,
    /// The screen reader, in a window opened with [`Shown::listening`].
    reader: Option<crate::reader::stand_in::Reader>,
    cx: &'a mut VisualTestContext,
}

#[test]
fn only_what_ends_now_is_told() {
    use loft_protocol::ThreadStatus::*;
    let told = |before, after| has_finished(Some(before), after);
    assert!(told((Running, false), (Idle, false)));
    assert!(told((WaitingApproval, false), (Error, false)));
    // Another agent goes on with it, or didn't.
    assert!(!told((Running, false), (Idle, true)));
    assert!(told((Idle, false), (Error, false)));
    // It was put away, and is opened again.
    assert!(!told((Idle, true), (Error, false)));
    assert!(!told((Idle, true), (Error, true)));
    assert!(!told((Error, false), (Idle, false)));
    assert!(!has_finished(None, (Error, false)));
}

/// Asking for its models can start an agent's program: not while no window is there to pick one in.
#[gpui::test]
fn without_a_window_no_agent_is_started_for_its_models(cx: &mut TestAppContext) {
    let shown = Shown::new(cx);
    for is_behind in [false, true] {
        let asked = std::rc::Rc::new(std::cell::RefCell::new(vec![]));
        let hears = asked.clone();
        shown.store.update(shown.cx, |store, cx| {
            store.is_behind = is_behind;
            store.models_loading.clear();
            store.stand_in = Some(std::rc::Rc::new(move |body: &Request| {
                hears.borrow_mut().push(format!("{body:?}"));
                Ok(Response::Ok)
            }));
            store.ws_sub = Some(1);
            let mut thread = thread("a");
            store.workspace.threads = vec![thread.clone()];
            thread.status = loft_protocol::ThreadStatus::Idle;
            let event = loft_protocol::EventEnvelope {
                seq: 1,
                event: Event::ThreadUpdated { thread },
                at_ms: 0,
            };
            store.on_client_event(ClientEvent::Event { sub_id: 1, event }, cx);
        });
        shown.cx.run_until_parked();
        let asks = (asked.borrow().iter()).any(|body| body.contains("ListModels"));
        assert_eq!(asks, !is_behind, "{:?}", asked.borrow());
    }
}

/// A chat with so many rows, the way the engine sends one: a question, an answer, and the line under them, over and over; an agent writes the
/// last answer.
fn chat(id: &str, rows: usize) -> Snapshot {
    let turns = rows / 3;
    let mut said = vec![];
    let item = |n: usize, turn: usize, status: &str, body: Value| {
        json!({
            "id": format!("{id}-{n}"), "thread_id": id, "turn_id": format!("{id}-turn{turn}"), "ordinal": n,
            "status": status, "body": body, "updated_at_ms": 0,
        })
    };
    for turn in 0..=turns {
        let state = if turn == turns {
            "in_progress"
        } else {
            "completed"
        };
        let ask = json!({"kind": "user_message", "text": format!("Question {turn}")});
        said.push(item(turn * 2, turn, "completed", ask));
        let text = format!("Answer **{turn}**, with a `word` or two.\n\nAnd a line.");
        let answer = json!({"kind": "assistant_message", "text": text});
        said.push(item(turn * 2 + 1, turn, state, answer));
    }
    let turns: Vec<Value> = (0..=turns)
        .map(|turn| {
            let over = turn < turns;
            json!({
                "id": format!("{id}-turn{turn}"), "thread_id": id, "ordinal": turn,
                "status": if over { "completed" } else { "running" },
                "started_at_ms": 1_000, "ended_at_ms": over.then_some(2_000),
            })
        })
        .collect();
    let of = |value: Value| serde_json::from_value(value).unwrap();
    Snapshot::Thread {
        seq: 1,
        thread: thread(id),
        turns: turns.into_iter().map(of).collect(),
        items: (said.into_iter())
            .map(|item| serde_json::from_value(item).unwrap())
            .collect(),
        requests: vec![],
        queue: vec![],
        older: false,
        outline: vec![],
    }
}

fn thread(id: &str) -> loft_protocol::Thread {
    serde_json::from_value(json!({
        "id": id, "project_id": "p", "title": id, "harness": "fake", "model": null,
        "interaction_mode": "ask", "cwd": "/", "status": "running", "created_at_ms": 0, "updated_at_ms": 0,
    }))
    .unwrap()
}

fn id(chat: &str) -> ThreadId {
    ThreadId::from(chat.to_owned())
}

impl<'a> Shown<'a> {
    fn new(cx: &'a mut TestAppContext) -> Self {
        let shown = Self::on(cx, None);
        shown.cx.simulate_resize(size(px(1200.), px(800.)));
        shown
    }

    /// The same on a computer with a screen reader on. (Its window takes keys, but nothing of the pointer.)
    pub(crate) fn listening(cx: &'a mut TestAppContext) -> Self {
        let reader = crate::reader::stand_in::turn_on(cx);
        let mut shown = Self::on(cx, Some(reader));
        shown.draws();
        shown
    }

    fn on(cx: &'a mut TestAppContext, reader: Option<crate::reader::stand_in::Reader>) -> Self {
        built::clear();
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::new(home.path());
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let handle = runtime.handle().clone();
        let store = cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::init(paths.clone(), cx);
            crate::bind_keys(cx);
            crate::windows::init(handle.clone(), paths.clone(), cx);
            cx.new(|cx| {
                let mut store = AppStore::unconnected(handle, paths, None, cx);
                store.conn = ConnState::Connected;
                store
            })
        });
        let shown = store.clone();
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let workspace = cx.new(|cx| WorkspaceView::new(shown, window, cx));
            view = Some(workspace.clone());
            gpui_kit::component::Root::new(workspace, window, cx)
        });
        Shown {
            _home: home,
            _runtime: runtime,
            store,
            view: view.unwrap(),
            reader,
            cx,
        }
    }

    /// The switch in Settings ▸ General.
    pub(crate) fn has_extras(&mut self, on: bool) {
        self.cx.update(|_, cx| crate::theme::set_extras(on, cx));
        self.draws();
    }

    /// The engine sent a chat.
    fn gets(&mut self, name: &str, rows: usize) {
        self.store.update(self.cx, |store, cx| {
            store.workspace.threads.push(thread(name));
            let state = store.ensure_thread(&id(name), cx);
            state.update(cx, |state, cx| state.apply_snapshot(chat(name, rows), cx));
        });
    }

    fn opens(&mut self, name: &str) {
        self.store
            .update(self.cx, |store, cx| store.select_thread(id(name), cx));
        self.draws();
    }

    fn draws(&mut self) {
        self.cx.run_until_parked();
        self.cx.update(|window, _| window.refresh());
        self.cx.run_until_parked();
        // (Twice: what is measured in one picture is used in the next.)
        for _ in 0..2 {
            let Some(reader) = &self.reader else { break };
            reader.draws();
            self.cx.run_until_parked();
        }
    }

    fn state(&self, name: &str) -> Entity<ThreadState> {
        self.store
            .read_with(self.cx, |store, _| store.threads[&id(name)].clone())
    }

    /// The agent goes on writing its answer in this chat.
    fn writes(&mut self, name: &str, words: usize) {
        self.writes_this(name, &vec![" more"; words]);
    }

    fn writes_this(&mut self, name: &str, words: &[&str]) {
        let state = self.state(name);
        for word in words {
            state.update(self.cx, |state, cx| {
                let last = state.model.as_ref().unwrap().items.last().unwrap();
                let ItemBody::AssistantMessage { text } = &last.body else {
                    unreachable!()
                };
                let delta = Delta {
                    thread_id: id(name),
                    item_id: last.id.clone(),
                    channel: DeltaChannel::Text,
                    offset: text.len(),
                    text: (*word).into(),
                };
                state.apply_delta(&delta, cx);
            });
            self.cx.run_until_parked();
        }
    }

    /// How many rows of it, and ticks beside them, were built since it was asked last.
    fn built(&mut self, name: &str) -> [usize; 2] {
        ["row", "tick"].map(|what| built::take(&id(name), what))
    }

    /// The agent asks whether it may.
    fn asks(&mut self, name: &str, request: &str) {
        self.asks_for(name, request, "tool_approval", json!({"command": "ls"}));
    }

    fn asks_for(&mut self, name: &str, request: &str, kind: &str, detail: Value) {
        let request = serde_json::from_value(json!({
            "id": request, "thread_id": name, "turn_id": null, "item_id": null, "kind": kind, "title": "Bash",
            "detail": detail, "options": ["allow_once", "deny"], "status": "open", "decision": null, "opened_at_ms": 0,
        }));
        self.state(name).update(self.cx, |state, cx| {
            let model = state.model.as_mut().unwrap();
            model.requests.push(request.unwrap());
            cx.notify();
        });
        self.draws();
    }

    /// The engine says that a request was answered.
    fn hears(&mut self, name: &str, request: &str) {
        self.state(name).update(self.cx, |state, cx| {
            let model = state.model.as_mut().unwrap();
            let mut requests = model.requests.iter_mut();
            let request = requests.find(|r| r.id.as_str() == request).unwrap();
            request.status = loft_protocol::RequestStatus::Resolved;
            cx.notify();
        });
        self.draws();
    }

    /// The agent is done in this chat.
    fn ends(&mut self, name: &str) {
        self.state(name).update(self.cx, |state, cx| {
            let model = state.model.as_mut().unwrap();
            let turn = model.turns.last_mut().unwrap();
            (turn.status, turn.ended_at_ms) = (loft_protocol::TurnStatus::Completed, Some(2_000));
            model.items.last_mut().unwrap().status = loft_protocol::ItemStatus::Completed;
            cx.notify();
        });
        self.store.update(self.cx, |store, cx| {
            let mut threads = store.workspace.threads.iter_mut();
            let thread = threads.find(|t| t.id == id(name)).unwrap();
            thread.status = loft_protocol::ThreadStatus::Idle;
            cx.notify();
        });
        self.draws();
    }

    pub(crate) fn reader(&self) -> &crate::reader::stand_in::Reader {
        self.reader.as_ref().expect("a window that listens")
    }

    /// How often it was answered since it was asked last.
    fn answered(&mut self, name: &str) -> usize {
        self.cx.run_until_parked();
        built::take(&id(name), "answer")
    }

    /// The `clicks`th click in a row on Allow, and how often it counted.
    fn allows(&mut self, name: &str, clicks: usize) -> usize {
        let at = self.cx.debug_bounds("AllowOnce").expect("Allow is there");
        let position = at.center();
        let (button, modifiers) = (gpui::MouseButton::Left, gpui::Modifiers::default());
        self.cx.simulate_event(gpui::MouseDownEvent {
            position,
            modifiers,
            button,
            click_count: clicks,
            first_mouse: false,
        });
        self.cx.simulate_event(gpui::MouseUpEvent {
            position,
            modifiers,
            button,
            click_count: clicks,
        });
        self.answered(name)
    }

    fn waits(&mut self, ms: u64) {
        self.cx.executor().advance_clock(Duration::from_millis(ms));
        self.draws();
    }

    /// Lets time pass picture by picture.
    fn plays(&mut self, ms: u64) {
        (0..ms / 50).for_each(|_| self.waits(50));
    }

    /// What is in the message box.
    fn message(&self, name: &str) -> String {
        self.cx.read(|cx| self.view.read(cx).written(&id(name), cx))
    }

    /// A place in the message box that is no button.
    fn in_the_box(&mut self) -> gpui::Point<gpui::Pixels> {
        let of = self.cx.debug_bounds("message box").expect("a box");
        gpui::point(of.center().x, of.top() + px(24.))
    }

    fn cue(&self) -> (gpui::Point<gpui::Pixels>, State, Option<Picture>) {
        self.cx.read(|cx| self.view.read(cx).cue.read(cx).seen())
    }

    /// The first row on the screen.
    fn top(&self, name: &str) -> usize {
        let state = self.state(name);
        self.cx.read(|cx| {
            let scroller = state.read(cx).scroller.read(cx);
            scroller.logical_scroll_top().item_ix
        })
    }

    /// The answers whose Markdown was read, each with what it was read into.
    fn read(&self, name: &str) -> HashMap<ItemId, gpui_kit::EntityId> {
        let state = self.state(name);
        self.cx.read(|cx| {
            let read = state.read(cx).markdown.iter();
            read.map(|(id, text)| (id.clone(), text.entity_id()))
                .collect()
        })
    }
}

#[gpui::test]
fn only_what_is_on_the_screen_is_built_however_long_the_chat(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    // (With the ticks beside it.)
    app.has_extras(true);
    app.gets("short", SHORT);
    app.gets("long", LONG);
    let rows = |app: &Shown, name| {
        app.state(name)
            .read_with(app.cx, |state, _| state.rows.len())
    };
    assert!(rows(&app, "long") >= LONG);
    let counts = ["short", "long"].map(|name| {
        app.opens(name);
        let opened = app.built(name);
        app.writes(name, 5);
        (opened, app.built(name), app.read(name).len())
    });
    let (opened, written, read) = counts[0];
    assert!(
        [opened, written].as_flattened().iter().all(|n| *n > 0) && read > 0,
        "{counts:?}"
    );
    assert_eq!(counts[0], counts[1]);
}

#[gpui::test]
fn a_chat_nobody_sees_is_not_built_and_comes_back_as_it_was(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.gets("long", LONG);
    app.gets("other", SHORT);
    app.opens("long");
    // Somebody reads far up in it.
    let state = app.state("long");
    state.update(app.cx, |state, cx| {
        state
            .scroller
            .update(cx, |s, cx| s.scroll_to_item(LONG / 2, cx));
        cx.notify();
    });
    app.built("long");
    app.draws();
    let a_screen = app.built("long");
    let (top, read) = (app.top("long"), app.read("long"));
    assert_eq!(top, LONG / 2);

    // Leaving it builds nothing of it either.
    app.opens("other");
    assert_eq!(app.built("long"), [0, 0]);
    app.built("other");
    app.writes("long", 20);
    assert_eq!(
        app.built("other"),
        [0, 0],
        "nor the one that is on the screen"
    );
    app.draws();
    assert_eq!(app.built("long"), [0, 0]);

    app.opens("long");
    assert_eq!(app.top("long"), top);
    // What was read stays read, and nothing else needed to be.
    assert_eq!(app.read("long"), read);
    let back = app.built("long");
    assert!(
        back[0] > 0 && back[0] <= 2 * a_screen[0] && back[1] <= 2 * a_screen[1],
        "{back:?} {a_screen:?}"
    );
}

#[gpui::test]
fn an_approval_takes_no_press_meant_for_what_was_there_before(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.gets("chat", 30);
    app.opens("chat");
    app.asks("chat", "first");
    assert_eq!(app.allows("chat", 1), 0);
    app.waits(600);
    assert_eq!(app.allows("chat", 1), 0);
    app.waits(200);
    // Somebody who clicks fast is still clicking.
    assert_eq!(app.allows("chat", 2), 0);
    assert_eq!(app.allows("chat", 1), 1);
    app.waits(3_100);
    assert_eq!(app.allows("chat", 2), 1);
}

#[gpui::test]
fn the_second_press_on_one_approval_is_not_for_the_next(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.gets("chat", 30);
    app.opens("chat");
    app.asks("chat", "first");
    app.asks("chat", "second");
    app.waits(5_000);
    let at = |app: &mut Shown| app.cx.debug_bounds("AllowOnce").unwrap();
    let before = at(&mut app);
    assert_eq!(app.allows("chat", 1), 1);
    app.waits(50);
    app.hears("chat", "first");
    assert_eq!(at(&mut app), before, "the other card is where this one was");
    app.waits(100);
    assert_eq!(app.allows("chat", 2), 0);
    app.waits(3_000);
    assert_eq!(app.allows("chat", 1), 1);

    // The same when it was answered somewhere else.
    app.asks("chat", "third");
    app.waits(5_000);
    app.hears("chat", "second");
    assert_eq!(app.allows("chat", 1), 0);
}

#[gpui::test]
fn an_approval_that_comes_back_takes_no_press_at_first(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.gets("chat", 30);
    app.gets("other", 30);
    app.opens("chat");
    app.asks("chat", "first");
    app.waits(5_000);
    app.opens("other");
    app.waits(5_000);
    app.opens("chat");
    assert_eq!(app.allows("chat", 1), 0);
    app.waits(5_000);
    assert_eq!(app.allows("chat", 1), 1);
}

#[gpui::test]
fn no_key_answers_an_approval(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.gets("chat", 30);
    app.opens("chat");
    // Into the message box.
    let within = app.in_the_box();
    app.cx.simulate_click(within, gpui::Modifiers::default());
    app.cx.simulate_keystrokes("x");
    assert_eq!(app.message("chat"), "x", "the keys are there");
    app.cx.simulate_keystrokes("backspace");
    app.asks("chat", "first");
    app.waits(5_000);
    for keys in [
        "enter",
        "secondary-enter",
        "secondary-shift-enter",
        "secondary-shift-backspace",
        "1 enter",
        "secondary-a backspace",
        "tab enter",
        "tab space",
        "tab tab enter",
        "shift-tab enter",
        "shift-tab space",
    ] {
        app.cx.simulate_keystrokes(keys);
        app.waits(1_000);
        assert_eq!(app.answered("chat"), 0, "{keys}");
    }
}

#[gpui::test]
fn a_question_takes_no_key_at_first(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.gets("chat", 30);
    app.opens("chat");
    app.asks_for("chat", "first", "question", which());
    app.cx.simulate_keystrokes("1 enter");
    app.waits(300);
    assert_eq!(app.answered("chat"), 0);
    app.waits(1_000);
    app.cx.simulate_keystrokes("1 enter");
    app.waits(300);
    assert_eq!(app.answered("chat"), 1);
}

/// A question with two answers.
fn which() -> Value {
    json!({"questions": [{
        "id": "q", "question": "Which?", "header": "Which", "multi_select": false,
        "options": [{"label": "One", "description": ""}, {"label": "Two", "description": ""}],
    }]})
}

#[gpui::test]
fn what_an_agent_asks_has_a_row_for_each_answer(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.gets("chat", 30);
    app.opens("chat");
    let input = json!({"tool": "Bash", "input": {"command": "ls"}});
    app.asks_for("chat", "first", "tool_approval", input);
    let at = |app: &mut Shown, answer| app.cx.debug_bounds(answer).unwrap();
    let (allow, deny) = (at(&mut app, "AllowOnce"), at(&mut app, "Deny"));
    assert_eq!((allow.left(), allow.right()), (deny.left(), deny.right()));
    assert!(allow.bottom() <= deny.top());
    // Without room for that they stand beside each other.
    app.cx.simulate_resize(size(px(1200.), px(520.)));
    app.draws();
    let (allow, deny) = (at(&mut app, "AllowOnce"), at(&mut app, "Deny"));
    assert!(allow.right() < deny.left() && allow.top() == deny.top());
}

#[gpui::test]
fn what_aere_asks_has_its_main_button_at_the_right(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.gets("chat", 30);
    app.opens("chat");
    app.asks_for(
        "chat",
        "first",
        "tool_approval",
        json!({"ask": "May it use example.com?"}),
    );
    let allow = app.cx.debug_bounds("AllowOnce").unwrap();
    let deny = app.cx.debug_bounds("Deny").unwrap();
    assert!(deny.right() < allow.left() && deny.top() == allow.top());
    assert!(deny.left() > px(600.), "{deny:?}");
}

#[gpui::test]
fn a_form_leaves_the_keys_to_a_message_being_written(cx: &mut TestAppContext) {
    for (kind, detail) in [
        ("question", which()),
        ("secret", json!({"secret": {"label": "Token"}})),
    ] {
        let mut app = Shown::new(cx);
        app.gets("chat", 30);
        app.opens("chat");
        let within = app.in_the_box();
        app.cx.simulate_click(within, gpui::Modifiers::default());
        // Begun long ago, and gone on with.
        app.cx.simulate_input("Take ");
        app.waits(10_000);
        app.asks_for("chat", "first", kind, detail);
        app.waits(5_000);
        app.cx.simulate_input("1 or 2");
        app.waits(100);
        assert_eq!(app.message("chat"), "Take 1 or 2", "{kind}");
        assert_eq!(app.answered("chat"), 0, "{kind}");
    }
}

#[gpui::test]
fn a_form_that_left_the_keys_alone_is_reached_with_tab(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.gets("chat", 30);
    app.opens("chat");
    let within = app.in_the_box();
    app.cx.simulate_click(within, gpui::Modifiers::default());
    app.cx.simulate_input("Take ");
    app.asks_for("chat", "first", "question", which());
    app.waits(5_000);
    app.cx.simulate_keystrokes("shift-tab");
    app.waits(5_000);
    app.cx.simulate_keystrokes("1 enter");
    app.waits(300);
    assert_eq!(app.message("chat"), "Take ");
    assert_eq!(app.answered("chat"), 1);
}

#[gpui::test]
fn a_form_takes_no_keys_from_somebody_who_types_elsewhere(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.gets("chat", 30);
    app.opens("chat");
    app.cx.simulate_keystrokes("x");
    app.asks_for("chat", "first", "question", which());
    app.waits(5_000);
    app.cx.simulate_keystrokes("1 enter");
    app.waits(100);
    assert_eq!(app.answered("chat"), 0);
}

#[gpui::test]
fn a_form_waits_until_the_keys_stop(cx: &mut TestAppContext) {
    for (kind, detail, keys) in [
        ("question", which(), "1"),
        ("secret", json!({"secret": {"label": "Token"}}), "a"),
    ] {
        let mut app = Shown::new(cx);
        app.gets("chat", 30);
        app.opens("chat");
        app.waits(5_000);
        app.asks_for("chat", "first", kind, detail);
        for _ in 0..10 {
            app.cx.simulate_keystrokes(keys);
            app.waits(300);
        }
        app.cx.simulate_keystrokes("enter");
        app.waits(100);
        assert_eq!(app.answered("chat"), 0, "{kind}");
        app.waits(1_000);
        app.cx.simulate_keystrokes(keys);
        app.cx.simulate_keystrokes("enter");
        app.waits(100);
        assert_eq!(app.answered("chat"), 1, "{kind}");
    }
}

#[gpui::test]
fn an_approval_pushed_under_the_pointer_takes_no_press_at_first(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.gets("chat", 30);
    app.opens("chat");
    // Into the message box: it grows with its lines, and the card goes up.
    let none = gpui::Modifiers::default();
    let within = app.in_the_box();
    app.cx.simulate_click(within, none);
    app.asks("chat", "first");
    app.waits(5_000);
    let at = |app: &mut Shown| app.cx.debug_bounds("AllowOnce").unwrap().center();
    let writes = |app: &mut Shown| {
        app.cx.simulate_input(&"word ".repeat(200));
        app.draws();
    };
    let before = at(&mut app);
    writes(&mut app);
    let pushed = at(&mut app);
    assert!(before.y - pushed.y > px(100.), "{before:?} {pushed:?}");
    app.cx.simulate_keystrokes("secondary-a backspace");
    app.draws();
    assert_eq!(at(&mut app), before);
    app.cx.simulate_mouse_move(pushed, None, none);
    app.waits(5_000);
    writes(&mut app);
    assert_eq!(at(&mut app), pushed);
    assert_eq!(app.allows("chat", 1), 0);
    app.waits(1_000);
    assert_eq!(app.allows("chat", 1), 1);
}

#[gpui::test]
fn the_inbox_holds_back_answers_alone(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.gets("chat", 30);
    app.opens("chat");
    app.asks("chat", "first");
    app.store.update(app.cx, |store, cx| {
        store.workspace.threads[0].status = loft_protocol::ThreadStatus::WaitingApproval;
        store.inbox_open = true;
        cx.notify();
    });
    app.waits(100);
    let press = |app: &mut Shown, what: &'static str| {
        let at = app.cx.debug_bounds(what).expect(what).center();
        app.cx.simulate_click(at, gpui::Modifiers::default());
        app.cx.run_until_parked();
    };
    press(&mut app, "inbox-approve");
    assert_eq!(app.answered("chat"), 0);
    press(&mut app, "inbox-read");
    let read = |app: &Shown| app.store.read_with(app.cx, |s, _| s.inbox_read.clone());
    assert!(!read(&app).is_empty());
}

#[gpui::test]
fn a_new_approval_leaves_presses_beside_it_alone(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.gets("chat", 30);
    app.opens("chat");
    app.plays(3_000);
    app.asks("chat", "first");
    let (on, ..) = app.cue();
    let (left, none) = (gpui::MouseButton::Left, gpui::Modifiers::default());
    app.cx.simulate_mouse_down(on, left, none);
    assert_eq!(app.cue().1, State::Pressed);
}

#[gpui::test]
fn nothing_is_drawn_when_nothing_happens(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.gets("chat", 30);
    app.opens("chat");
    app.plays(1_000);
    app.ends("chat");
    app.plays(20_000);
    app.built("chat");
    for _ in 0..600 {
        app.cx.executor().advance_clock(Duration::from_millis(100));
        app.cx.run_until_parked();
    }
    assert_eq!(app.built("chat"), [0, 0]);
}

#[gpui::test]
fn cue_is_taken_where_he_is_and_let_go(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.cx.update(|window, _| window.activate_window());
    app.gets("chat", 30);
    app.opens("chat");
    app.plays(3_000);
    let (left, none) = (gpui::MouseButton::Left, gpui::Modifiers::default());
    let (on, ..) = app.cue();
    let beside = on + gpui::point(px(120.), px(0.));
    app.cx.simulate_mouse_down(beside, left, none);
    assert_eq!(app.cue().1, State::Sits);
    app.cx.simulate_mouse_up(beside, left, none);

    app.cx.simulate_mouse_down(on, left, none);
    assert_eq!(app.cue().1, State::Pressed);
    let up = on - gpui::point(px(40.), px(120.));
    app.cx.simulate_mouse_move(up, left, none);
    app.waits(50);
    assert_eq!(app.cue().1, State::Held);
    app.cx.simulate_mouse_up(up, left, none);
    assert!(!matches!(app.cue().1, State::Pressed | State::Held));
    app.plays(10_000);
    assert_eq!(app.cue().1, State::Sits);
}

#[gpui::test]
fn with_less_motion_cue_still_shows_what_goes_on(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.cx.update(|_, cx| cx.set_reduce_motion(true));
    app.gets("chat", 30);
    app.opens("chat");
    app.plays(3_000);
    let (.., works) = app.cue();
    assert!(works.is_some());
    app.plays(1_000);
    let near = app.cue().0 - gpui::point(px(80.), px(60.));
    app.cx
        .simulate_mouse_move(near, None, gpui::Modifiers::default());
    app.plays(1_000);
    assert!(app.cue().2 == works, "he moved");
    app.asks("chat", "first");
    app.plays(3_000);
    assert!(app.cue().2 != works, "he didn't look up");
}

#[gpui::test]
fn what_a_thread_tells_its_coordinator_is_a_line_that_leads_to_it(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let mut helper = thread("helper");
    helper.title = "Look it up".into();
    let role = json!({"kind": "thread", "number": 3, "started_by": "coordinator"});
    helper.role = Some(serde_json::from_value(role).unwrap());
    let mut told = chat("chat", 3);
    let Snapshot::Thread {
        items,
        thread: chat,
        ..
    } = &mut told
    else {
        unreachable!()
    };
    chat.role = Some(loft_protocol::ThreadRole::Coordinator);
    items[0].body = ItemBody::UserMessage {
        text: "It is there. ".repeat(50),
        attachments: vec![],
        from: Some(loft_protocol::MessageFrom::Thread { number: 3 }),
    };
    app.store.update(app.cx, |store, cx| {
        store.workspace.threads.extend([thread("chat"), helper]);
        let state = store.ensure_thread(&id("chat"), cx);
        state.update(cx, |state, cx| state.apply_snapshot(told, cx));
    });
    app.opens("chat");

    let left = gpui::MouseButton::Left;
    let none = gpui::Modifiers::default();
    let height = |app: &mut Shown| app.cx.debug_bounds("news").expect("it shows").size.height;
    let folded = height(&mut app);
    let words = app.cx.debug_bounds("news words").unwrap().center();
    app.cx.simulate_mouse_down(words, left, none);
    app.cx.simulate_mouse_up(words, left, none);
    app.draws();
    assert!(height(&mut app) > folded * 1.5);

    let name = app.cx.debug_bounds("news from").unwrap().center();
    app.cx.simulate_mouse_down(name, left, none);
    app.cx.simulate_mouse_up(name, left, none);
    app.draws();
    let shown = app
        .store
        .read_with(app.cx, |store, _| store.selected.clone());
    assert_eq!(shown, Some(id("helper")));
}

/// The engine says how a step of the last turn stands.
fn steps(app: &mut Shown, name: &str, item: &str, status: &str, body: Value) {
    let state = app.state(name);
    state.update(app.cx, |state, cx| {
        let model = state.model.as_ref().unwrap();
        let (turn, ordinal) = (model.turns.last().unwrap().id.clone(), model.items.len());
        let now = state.engine_ms(cx);
        let item = json!({
            "id": item, "thread_id": name, "turn_id": turn, "ordinal": ordinal, "status": status, "body": body,
            "updated_at_ms": now, "started_at_ms": now,
        });
        let event = json!({
            "seq": model.seq + 1, "thread_id": name, "at_ms": 0,
            "event": { "type": "item_upserted", "item": item },
        });
        state.apply_event(&serde_json::from_value(event).unwrap(), cx);
    });
    app.draws();
}

#[gpui::test]
fn the_steps_are_one_line_and_a_press_opens_them_above_it(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.gets("chat", 30);
    app.opens("chat");
    let read = |file: &str| {
        json!({
            "kind": "tool_call", "tool": "Read", "tool_kind": "file_read", "title": file,
            "input": { "file_path": file }, "output": null, "is_error": false,
        })
    };
    let says = |app: &Shown| {
        app.state("chat").read_with(app.cx, |state, _| {
            let shown = state.now_line.shown().expect("a turn runs");
            format!("{} {}", shown.verb, shown.rest).trim().to_owned()
        })
    };
    // The rows from the agent's last words on.
    let rows = |app: &Shown| {
        app.state("chat").read_with(app.cx, |state, _| {
            let rows = state.rows.iter().rev();
            let is_said = |row: &&Row| !matches!(row, Row::Item(_));
            let mut kinds: Vec<_> = (rows.take_while(is_said))
                .map(|row| match row {
                    Row::Work { behind, .. } => format!("line {}", behind.len()),
                    Row::WorkRollup { steps, .. } => format!("fold {}", steps.len()),
                    Row::WorkStep { .. } => "step".to_owned(),
                    other => format!("{other:?}"),
                })
                .collect();
            kinds.reverse();
            kinds.join(", ")
        })
    };
    // (Playful words, while no step says what goes on.)
    let is_playful = |app: &Shown| {
        app.state("chat").read_with(app.cx, |state, _| {
            state.now_line.shown().is_some_and(|shown| shown.is_by_hand)
        })
    };
    assert!(is_playful(&app));
    assert_eq!(rows(&app), "line 0");
    // (No words go within a blink.)
    app.waits(900);
    steps(&mut app, "chat", "a", "in_progress", read("src/a.rs"));
    assert_eq!(
        (says(&app).as_str(), rows(&app).as_str()),
        ("Reading a.rs", "line 1")
    );
    steps(&mut app, "chat", "a", "completed", read("src/a.rs"));
    steps(&mut app, "chat", "b", "completed", read("src/b.rs"));
    assert_eq!(rows(&app), "line 2");

    let press = |app: &mut Shown| {
        let at = app.cx.debug_bounds("now-line").expect("the line is there");
        app.cx
            .simulate_click(at.center(), gpui::Modifiers::default());
        app.draws();
    };
    press(&mut app);
    assert_eq!(rows(&app), "step, line 0");
    press(&mut app);
    assert_eq!(rows(&app), "line 2");

    // Its sentence stays a moment, and nothing but time takes it away.
    app.waits(1_250);
    assert_eq!(says(&app), "Reading a.rs");
    app.waits(100);
    assert!(is_playful(&app));
    // A search finds a step behind the line, too.
    let row_of = |app: &Shown, item: &str| {
        app.state("chat").read_with(app.cx, |state, _| {
            let row = state.row_of_item(&ItemId(item.to_owned())).unwrap();
            state.rows[row].clone()
        })
    };
    assert!(matches!(row_of(&app, "a"), Row::Work { .. }));

    // While it asks the line says so and stands still, and nothing looks at it.
    app.asks("chat", "r");
    app.state("chat")
        .update(app.cx, |state, cx| state.sync_rows(None, cx));
    assert_eq!(
        (says(&app).as_str(), rows(&app).as_str()),
        ("Waiting for you", "line 2")
    );
    app.state("chat")
        .read_with(app.cx, |state, _| assert!(state.ticker.is_none()));
    app.hears("chat", "r");
    app.state("chat")
        .update(app.cx, |state, cx| state.sync_rows(None, cx));
    assert!(is_playful(&app));
    assert_eq!(rows(&app), "line 2");

    // One it asks in passing lets it go on, and so does one it was refused and may be allowed.
    let mut passing = which();
    passing[loft_protocol::ASKED_WITH] = json!(loft_protocol::ASK_PERSON);
    app.asks_for("chat", "p", "question", passing);
    app.state("chat")
        .update(app.cx, |state, cx| state.sync_rows(None, cx));
    assert!(is_playful(&app));
    app.hears("chat", "p");

    // Words of the agent's fold what is above them, and it goes on under them.
    let words = json!({ "kind": "assistant_message", "text": "Now the other." });
    steps(&mut app, "chat", "w", "completed", words);
    assert_eq!(rows(&app), "line 0");
    // While what they ask is on a card they aren't there twice.
    let is_there = |app: &mut Shown| {
        app.state("chat").update(app.cx, |state, cx| {
            state.sync_rows(None, cx);
            state.row_of_item(&ItemId("w".into())).is_some()
        })
    };
    assert!(is_there(&mut app));
    let mut asked = which();
    asked[loft_protocol::ASKED_IN] = json!("call_1");
    app.asks_for("chat", "in", "question", asked);
    app.state("chat").update(app.cx, |state, _| {
        let request = state.model.as_mut().unwrap().requests.last_mut();
        request.unwrap().item_id = Some(ItemId("w".into()));
    });
    assert!(!is_there(&mut app));
    app.hears("chat", "in");
    assert!(is_there(&mut app));
    steps(&mut app, "chat", "c", "in_progress", read("src/c.rs"));
    assert_eq!(rows(&app), "line 1");
    let folds = app.state("chat").read_with(app.cx, |state, _| {
        (state.rows.iter())
            .filter(|row| matches!(row, Row::WorkRollup { steps, .. } if steps.len() == 2))
            .count()
    });
    assert_eq!(folds, 1);
    assert!(matches!(row_of(&app, "a"), Row::WorkRollup { .. }));
    // Opened, the step has its own row there.
    app.state("chat").update(app.cx, |state, cx| {
        let fold = state.rows.iter().find_map(|row| match row {
            Row::WorkRollup { key, .. } => Some(key.clone()),
            _ => None,
        });
        state.toggle_rollup(fold.unwrap(), cx);
    });
    assert!(matches!(row_of(&app, "a"), Row::WorkStep { .. }));

    // When the turn is over the line is, too, and nothing looks at it again.
    app.ends("chat");
    app.state("chat")
        .update(app.cx, |state, cx| state.sync_rows(None, cx));
    app.state("chat").read_with(app.cx, |state, _| {
        assert!(state.ticker.is_none() && state.now_line.shown().is_none());
        assert!(
            !state
                .rows
                .iter()
                .any(|row| matches!(row, Row::WorkRollup { .. }))
        );
    });
}

/// What Codex asks in passing is a message; the card has it, and then the answers stand in its place. The message that tells the agent of
/// them isn't shown as well.
#[gpui::test]
fn what_was_asked_in_passing_is_there_once(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.gets("chat", 3);
    app.opens("chat");
    let words = json!({ "kind": "assistant_message", "text": "Which?" });
    steps(&mut app, "chat", "asks", "completed", words);
    let mut asked = which();
    asked[loft_protocol::ASKED_IN] = json!("call_1");
    app.asks_for("chat", "in", "question", asked);
    let answers = |app: &mut Shown, decision: loft_protocol::DecisionKind| {
        app.state("chat").update(app.cx, |state, _| {
            let request = state.model.as_mut().unwrap().requests.last_mut().unwrap();
            request.item_id = Some(ItemId("asks".into()));
            request.decision = Some(decision);
            let given = json!({ "answers": [{ "id": "q", "answers": ["Two"] }] });
            request.reply = serde_json::from_value(given).ok();
        });
        app.hears("chat", "in");
    };
    let is_there = |app: &mut Shown, item: &str| {
        app.state("chat").update(app.cx, |state, cx| {
            state.sync_rows(None, cx);
            state.row_of_item(&ItemId(item.into())).is_some()
        })
    };
    answers(&mut app, loft_protocol::DecisionKind::AllowOnce);
    let said = json!({ "agent": "codex", "text": "<form>" });
    let told = json!({ "kind": "user_message", "text": "Re: Which?\nTwo", "from": { "who": "answer", "said": said, "is_with_question": true } });
    steps(&mut app, "chat", "told", "completed", told);
    let words = json!({ "kind": "assistant_message", "text": "Two it is." });
    steps(&mut app, "chat", "goes on", "completed", words);
    app.ends("chat");
    assert!(is_there(&mut app, "asks") && !is_there(&mut app, "told"));
    app.draws();
    assert!(app.cx.debug_bounds("you answered").is_some());

    // Stopped instead, the message says it.
    answers(&mut app, loft_protocol::DecisionKind::DenyAndStop);
    app.draws();
    assert!(app.cx.debug_bounds("you answered").is_none());
}

/// A new chat begins with the agent that the person used last, if it is there and signed in.
#[gpui::test]
fn the_usual_agent_is_the_one_used_last(cx: &mut TestAppContext) {
    use loft_protocol::HarnessId;
    let app = Shown::new(cx);
    app.store.update(app.cx, |store, cx| {
        let agent = |id: &str| HarnessId(id.into());
        let mut chats = [thread("old"), thread("new"), thread("automated")];
        for (at, chat) in chats.iter_mut().enumerate() {
            chat.started_at_ms = Some(at as i64);
        }
        (chats[0].harness, chats[1].harness) = (agent("claude"), agent("codex"));
        chats[2].automation_id = Some("auto".to_owned().into());
        store.workspace.threads.extend(chats);
        store.on_workspace_snapshot(cx);
        assert_eq!(store.usual_agent(), agent("codex"));
        // Picked since, it stays when the line to the engine comes back.
        store.default_harness = agent("claude");
        store.on_workspace_snapshot(cx);
        assert_eq!(store.usual_agent(), agent("claude"));
        store.default_harness = agent("opencode");
        assert_eq!(store.usual_agent(), agent("opencode"), "nobody looked yet");
        let missing = serde_json::from_str(r#"{"installed": false}"#).unwrap();
        store.harness_status.insert(agent("opencode"), missing);
        assert_eq!(store.usual_agent(), agent("claude"), "it isn't here");
        store.default_harness = agent("one-that-was-taken-out");
        assert_eq!(store.usual_agent(), agent("claude"));
    });
}

#[path = "workspace/projects_tests.rs"]
mod projects;
#[path = "setting_up_tests.rs"]
mod setting_up;

/// The question on the screen gets it, and what was picked before stays. (With one question the engine does it.)
#[gpui::test]
fn a_message_answers_the_question_that_is_shown(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.gets("a", 30);
    app.opens("a");
    let within = app.in_the_box();
    app.cx.simulate_click(within, gpui::Modifiers::default());
    app.cx.simulate_input("Nei");
    let mut asks = which();
    let mut second = asks["questions"][0].clone();
    second["id"] = json!("q2");
    asks["questions"].as_array_mut().unwrap().push(second);
    for question in asks["questions"].as_array_mut().unwrap() {
        question["allow_other"] = json!(true);
    }
    app.asks_for("a", "r", "question", asks);
    app.waits(5_000);
    app.cx.simulate_input("ther");
    built::sent();
    // Into the running turn is still that.
    app.cx.simulate_keystrokes("secondary-enter");
    assert_eq!(app.answered("a"), 0);
    built::sent();
    assert_eq!(app.message("a"), "Neither", "no engine took it");

    // (Only that nothing is left in the box.)
    let is_emptied = |sent: &[Request]| {
        let empties = |r: &Request| matches!(r, Request::SetDraft { text, .. } if text.is_empty());
        sent.iter().all(empties)
    };
    app.cx.simulate_keystrokes("enter");
    assert_eq!(app.message("a"), "");
    assert!(
        is_emptied(&built::sent()),
        "the second question is still to come"
    );
    // It goes away before the agent has all: what was written isn't lost.
    let requests = |app: &mut Shown, status: loft_protocol::RequestStatus| {
        app.state("a").update(app.cx, |state, cx| {
            state.model.as_mut().unwrap().requests[0].status = status;
            cx.notify();
        });
        app.draws();
    };
    requests(&mut app, loft_protocol::RequestStatus::Expired);
    assert_eq!(app.message("a"), "Neither");
    requests(&mut app, loft_protocol::RequestStatus::Open);
    app.waits(5_000);
    built::sent();
    app.cx.simulate_keystrokes("enter");
    assert!(is_emptied(&built::sent()));
    // The box is empty now: the second question stands in its place, and has the keys.
    app.waits(5_000);
    let press = |app: &mut Shown, what: &'static str| {
        let at = app.cx.debug_bounds(what).expect(what).center();
        app.cx.simulate_click(at, gpui::Modifiers::default());
        app.draws();
    };
    press(&mut app, "own words");
    built::sent();
    app.cx.simulate_input("Both");
    app.cx.simulate_keystrokes("enter");
    let sent = built::sent();
    let [
        Request::RespondRequest {
            reply: Some(reply), ..
        },
    ] = &sent[..]
    else {
        panic!("{sent:?}");
    };
    let answers = reply.answers.iter().map(|a| (&a.id[..], &a.answers[0][..]));
    assert_eq!(
        answers.collect::<Vec<_>>(),
        [("q", "Neither"), ("q2", "Both")]
    );
    // No engine took that either: the form waits for them again.
    app.waits(5_000);
    app.cx.simulate_input(" again");
    app.cx.simulate_keystrokes("enter");
    assert!(matches!(
        &built::sent()[..],
        [Request::RespondRequest { .. }]
    ));
    // It goes while the answer is on its way, which is refused: the words are in the box again.
    requests(&mut app, loft_protocol::RequestStatus::Expired);
    app.waits(100);
    let words = app.message("a");
    assert!(words.contains("Neither"), "{words}");
}

/// With one question the engine takes it for the answer, if the person had time to read that.
#[gpui::test]
fn a_message_names_the_question_that_was_there_to_read(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.gets("a", 30);
    app.opens("a");
    let within = app.in_the_box();
    app.cx.simulate_click(within, gpui::Modifiers::default());
    app.cx.simulate_input("Neither");
    let mut asks = which();
    asks["questions"][0]["allow_other"] = json!(true);
    app.asks_for("a", "r", "question", asks);
    app.draws();
    let mut enters = |after: u64| {
        app.waits(after);
        built::sent();
        app.cx.simulate_keystrokes("enter");
        let sent = built::sent();
        assert_eq!(app.message("a"), "Neither", "no engine took it");
        match &sent[..] {
            [Request::Enqueue { answers, .. }, Request::SetDraft { .. }] => {
                answers.clone().map(|asked| asked.0)
            }
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(
        enters(1_000),
        None,
        "it was written before the question came"
    );
    assert_eq!(enters(2_000).as_deref(), Some("r"));
}

#[path = "ask/window_tests.rs"]
mod asking;

#[path = "usage_tests.rs"]
mod usage;

#[path = "earlier_chats_tests.rs"]
mod earlier_chats;
#[path = "header_tests.rs"]
mod header;
#[path = "pay_tests.rs"]
mod pay;

#[path = "media/window_tests.rs"]
mod media;
