// Changed for Aere Agents: new here.
//! What takes the whole window to see: with its own store, but no engine behind it.
//!
//! An approval takes no press that was meant for what was there before it.
//!
//! A long chat opens and switches at once: only the rows on the screen are built, nothing is built twice, and nothing for a chat nobody sees.
//! Counts, not times.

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
    cx: &'a mut VisualTestContext,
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
        let (view, cx) = cx.add_window_view(|window, cx| WorkspaceView::new(shown, window, cx));
        cx.simulate_resize(size(px(1200.), px(800.)));
        Shown {
            _home: home,
            _runtime: runtime,
            store,
            view,
            cx,
        }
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
    }

    fn state(&self, name: &str) -> Entity<ThreadState> {
        self.store
            .read_with(self.cx, |store, _| store.threads[&id(name)].clone())
    }

    /// The agent goes on writing its answer in this chat.
    fn writes(&mut self, name: &str, words: usize) {
        let state = self.state(name);
        for _ in 0..words {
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
                    text: " more".into(),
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
        let request = serde_json::from_value(json!({
            "id": request, "thread_id": name, "turn_id": null, "item_id": null, "kind": "tool_approval", "title": "Bash",
            "detail": {"command": "ls"}, "options": ["allow_once", "deny"], "status": "open", "decision": null, "opened_at_ms": 0,
        }));
        self.state(name).update(self.cx, |state, cx| {
            let model = state.model.as_mut().unwrap();
            model.requests.push(request.unwrap());
            cx.notify();
        });
        self.draws();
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
        self.cx.run_until_parked();
        built::take(&id(name), "answer")
    }

    fn waits(&mut self, ms: u64) {
        self.cx.executor().advance_clock(Duration::from_millis(ms));
        self.draws();
    }

    /// Lets time pass picture by picture.
    fn plays(&mut self, ms: u64) {
        (0..ms / 50).for_each(|_| self.waits(50));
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

    app.opens("other");
    app.built("long");
    app.writes("long", 20);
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
    app.waits(2_500);
    assert_eq!(app.allows("chat", 2), 1);
}

#[gpui::test]
fn cue_is_taken_where_he_is_and_let_go(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.gets("chat", 30);
    app.opens("chat");
    app.plays(3_000);
    let (left, none) = (gpui::MouseButton::Left, gpui::Modifiers::default());
    let (on, ..) = app.cue();
    let beside = on - gpui::point(px(120.), px(0.));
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
    assert!(app.cue().2 == works, "he moved");
    app.asks("chat", "first");
    app.plays(3_000);
    assert!(app.cue().2 != works, "he didn't look up");
}
