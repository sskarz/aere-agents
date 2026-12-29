// Changed for Aere Agents: new here.
//! Pictures in an answer, in the whole window: what is asked of the engine and when, and what a press does.

use super::*;
use loft_protocol::{MediaFound, MediaKind, Request, Response};
use std::cell::RefCell;
use std::rc::Rc;

const FILE: &str = "/work/a.png";
const GONE: &str = "/work/gone.png";
const ASKS: &str = "https://a.example/1.png";
const BESIDE: &str = "https://a.example/2.png";
const LINK: &str = "https://b.example/page";

/// What the person typed is asked for as if they pressed it.
type Asked = Rc<RefCell<Vec<(String, bool)>>>;

impl Shown<'_> {
    /// A stand-in for the engine, for which the pictures that ask are allowed once one was pressed.
    fn finds_media(&mut self) -> Asked {
        let store = self.store.clone();
        (self.cx).update(|window, cx| crate::windows::has_store(window, &store, cx));
        let asked = Asked::default();
        let engine = asked.clone();
        let is_allowed = std::cell::Cell::new(false);
        self.store.update(self.cx, |store, _| {
            store.stand_in = Some(Rc::new(move |body| {
                let Request::FindMedia {
                    target,
                    pressed,
                    typed,
                    ..
                } = body
                else {
                    return Ok(Response::Ok);
                };
                let pressed = &(*pressed || *typed);
                engine.borrow_mut().push((target.clone(), *pressed));
                is_allowed.set(is_allowed.get() || *pressed);
                let picture = MediaFound::File {
                    path: FILE.into(),
                    kind: MediaKind::Picture,
                    size: Some((300, 150)),
                    version: 1,
                };
                Ok(Response::Media {
                    found: match target.as_str() {
                        FILE | "/work/a&b.png" => picture,
                        ASKS | BESIDE if is_allowed.get() => picture,
                        ASKS | BESIDE => MediaFound::Asks,
                        LINK => MediaFound::Link {
                            address: LINK.into(),
                        },
                        _ => MediaFound::Missing,
                    },
                })
            }));
        });
        asked
    }

    fn has_said(&mut self, name: &str, item: &str, text: &str) {
        let body = json!({"kind": "assistant_message", "text": text});
        steps(self, name, item, "completed", body);
        self.draws();
    }

    fn size_of(&mut self, what: &'static str) -> (f32, f32) {
        let bounds = self.cx.debug_bounds(what);
        let size = bounds.unwrap_or_else(|| panic!("no {what}")).size;
        (size.width.into(), size.height.into())
    }
}

fn sorted(asked: &Asked) -> Vec<(String, bool)> {
    let mut all = std::mem::take(&mut *asked.borrow_mut());
    all.sort();
    all
}

#[gpui::test]
fn pictures_are_looked_for_and_a_press_shows_those_that_wait(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let asked = app.finds_media();
    app.gets("chat", 3);
    app.opens("chat");
    app.has_said(
        "chat",
        "one",
        &format!("Look ![Mine]({FILE}) here.\n\n- ![One]({ASKS})\n- ![Two]({BESIDE})\n"),
    );
    app.has_said("chat", "two", &format!("![Gone]({GONE}) ![Page]({LINK})"));
    let once = |target: &str| (target.to_owned(), false);
    let all = [GONE, FILE, ASKS, BESIDE, LINK];
    let mut all: Vec<_> = all.into_iter().map(once).collect();
    all.sort();
    assert_eq!(sorted(&asked), all, "each once, however often it is drawn");
    app.draws();
    assert_eq!(sorted(&asked), []);

    // The one that shows stands alone among lines.
    assert_eq!(app.size_of("media picture /work/a.png"), (300., 150.));
    let line = app.size_of("media line https://a.example/1.png");
    assert_eq!(line.1, 44.);
    // How far under it the next answer stands.
    let below = |app: &mut Shown| {
        let mut top = |what| f32::from(app.cx.debug_bounds(what).unwrap().origin.y);
        top("media line /work/gone.png") - top("media picture /work/a.png")
    };
    let before = below(&mut app);

    app.clicks("media line https://a.example/1.png");
    app.draws();
    let pressed = (ASKS.to_owned(), true);
    // It, the one that waited beside it, and a file that may be there now.
    let mut now = vec![pressed, once(BESIDE), once(GONE)];
    now.sort();
    assert_eq!(sorted(&asked), now);
    // Three pictures: rows of one height, and what stands under them moves.
    for shown in [
        "media picture /work/a.png",
        "media picture https://a.example/1.png",
        "media picture https://a.example/2.png",
    ] {
        assert_eq!(app.size_of(shown).1, 150., "{shown}");
    }
    // (The third stands in a row of its own.)
    assert_eq!(below(&mut app) - before, 150. + 8.);

    // A step can have made the file.
    let step = json!({
        "kind": "tool_call", "tool": "Bash", "tool_kind": "command", "title": "ls", "input": {}, "output": "",
        "is_error": false,
    });
    steps(&mut app, "chat", "step", "completed", step);
    app.draws();
    // (Or written the one that shows again.)
    let mut now = vec![once(GONE), once(FILE)];
    now.sort();
    assert_eq!(sorted(&asked), now);
    // So can what ran beside the steps, until the turn ends.
    app.state("chat").update(app.cx, |state, cx| {
        let model = state.model.as_ref().unwrap();
        let mut turn = model.turns.last().unwrap().clone();
        turn.status = loft_protocol::TurnStatus::Completed;
        let event = json!({
            "seq": model.seq + 1, "thread_id": "chat", "at_ms": 0, "event": { "type": "turn_updated", "turn": turn },
        });
        state.apply_event(&serde_json::from_value(event).unwrap(), cx);
    });
    app.draws();
    // (The first one is out of sight by now.)
    assert!(!app.sees("media picture /work/a.png"));
    assert_eq!(sorted(&asked), [once(GONE)]);
    assert!(app.sees("media line https://b.example/page"));
}

#[gpui::test]
fn what_nobody_sees_is_not_looked_for(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let asked = app.finds_media();
    app.gets("chat", SHORT);
    app.state("chat").update(app.cx, |state, cx| {
        let mut chat = chat("chat", SHORT);
        let Snapshot::Thread { items, .. } = &mut chat else {
            unreachable!()
        };
        items[1].body = serde_json::from_value(json!({
            "kind": "assistant_message", "text": format!("![Far away]({FILE})"),
        }))
        .unwrap();
        state.apply_snapshot(chat, cx);
    });
    app.gets("other", 3);
    app.opens("chat");
    app.has_said("other", "hidden", &format!("![Elsewhere]({ASKS})"));
    assert_eq!(sorted(&asked), []);
    app.opens("other");
    app.draws();
    assert_eq!(sorted(&asked), [(ASKS.to_owned(), false)]);
}

/// What the person writes is shown as they wrote it, and loads nothing.
#[gpui::test]
fn a_message_shows_no_pictures(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let asked = app.finds_media();
    app.gets("chat", 3);
    app.opens("chat");
    let body = json!({"kind": "user_message", "text": format!("What is ![this]({FILE})?")});
    steps(&mut app, "chat", "mine", "completed", body);
    app.draws();
    assert!(!app.sees("media picture /work/a.png") && !app.sees("media line /work/a.png"));
    assert_eq!(sorted(&asked), []);
}

/// Only what they typed in the box of this chat themselves, not what an agent proposed there.
#[gpui::test]
fn the_engine_hears_which_address_the_person_typed(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let asked = app.finds_media();
    app.gets("chat", 3);
    app.opens("chat");
    app.state("chat").update(app.cx, |state, _| {
        let thread = &mut state.model.as_mut().unwrap().thread;
        thread.suggestion = Some(format!("Look at {BESIDE}"));
    });
    let words = format!("Show me {ASKS}, and {BESIDE}");
    app.store.update(app.cx, |store, cx| {
        crate::media::typed(store, &ThreadId("chat".into()), &words, cx);
    });
    app.has_said(
        "chat",
        "one",
        &format!("![One]({ASKS})\n\n![Two]({BESIDE})"),
    );
    let all = [(ASKS.to_owned(), true), (BESIDE.to_owned(), false)];
    assert_eq!(sorted(&asked), all);
}

/// A quote, a recalled message or one that an answer already has isn't typing.
#[gpui::test]
fn words_that_came_by_a_press_are_not_typed(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let asked = app.finds_media();
    app.gets("chat", 3);
    app.opens("chat");
    app.has_said("chat", "one", &format!("I would show {BESIDE}"));
    let chat = ThreadId("chat".into());
    let store = app.store.clone();
    app.cx.update(|_, cx| {
        crate::media::offered(&store, &chat, &format!("> See {ASKS}"), cx);
        let sent = format!("> See {ASKS}\n\nand {BESIDE}");
        store.update(cx, |store, cx| crate::media::typed(store, &chat, &sent, cx));
    });
    app.has_said(
        "chat",
        "two",
        &format!("![One]({ASKS})\n\n![Two]({BESIDE})"),
    );
    let all = [(ASKS.to_owned(), false), (BESIDE.to_owned(), false)];
    assert_eq!(sorted(&asked), all);
}

/// Nor is one that came in another agent's message.
#[gpui::test]
fn what_another_agent_wrote_is_not_typed(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let asked = app.finds_media();
    app.gets("chat", 3);
    app.opens("chat");
    let from = json!({"who": "other_project", "name": "Site"});
    let body = json!({"kind": "user_message", "text": format!("See {ASKS}"), "from": from});
    steps(&mut app, "chat", "one", "completed", body);
    app.store.update(app.cx, |store, cx| {
        let words = format!("Show me {ASKS}, and {BESIDE}");
        crate::media::typed(store, &ThreadId("chat".into()), &words, cx);
    });
    app.has_said(
        "chat",
        "two",
        &format!("![One]({ASKS})\n\n![Two]({BESIDE})"),
    );
    let all = [(ASKS.to_owned(), false), (BESIDE.to_owned(), true)];
    assert_eq!(sorted(&asked), all);
}

/// In HTML the address is written another way.
#[gpui::test]
fn a_picture_in_html_gets_its_room(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.finds_media();
    app.gets("chat", 3);
    app.opens("chat");
    let text = format!("<img src=\"/work/a&amp;b.png\">\n\n![Gone]({GONE})");
    app.has_said("chat", "one", &text);
    app.has_said("chat", "two", &format!("![Page]({LINK})"));
    let mut top = |what| f32::from(app.cx.debug_bounds(what).unwrap().origin.y);
    let (line, page) = (
        top("media line /work/gone.png"),
        top("media line https://b.example/page"),
    );
    assert!(page >= line + 44., "{line} {page}");
}

/// While an answer is written, its pictures come as each of them is whole, and the last one with its end.
#[gpui::test]
fn pictures_come_while_the_answer_is_written(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let asked = app.finds_media();
    app.gets("chat", 3);
    app.opens("chat");
    app.writes_this("chat", &["\n\n![Mi", "ne](/work/", "a.png)", "\n\nAnd"]);
    app.draws();
    assert_eq!(sorted(&asked), [(FILE.to_owned(), false)]);
    app.writes_this("chat", &[" more.\n\n![Go", "ne](/work/gone.png)"]);
    app.draws();
    assert_eq!(sorted(&asked), []);
    let last = app.state("chat").read_with(app.cx, |state, _| {
        let last = state.model.as_ref().unwrap().items.last().unwrap();
        assert!(state.media.growing.contains_key(&last.id));
        last.clone()
    });
    let ItemBody::AssistantMessage { text } = &last.body else {
        unreachable!()
    };
    app.has_said("chat", last.id.as_str(), text);
    assert_eq!(sorted(&asked), [(GONE.to_owned(), false)]);
    let growing = |state: &ThreadState, _: &App| state.media.growing.len();
    assert_eq!(app.state("chat").read_with(app.cx, growing), 0);
}

/// One that is long and all of one block comes in parts while it is written. All of it is there when it ends, or is another.
#[gpui::test]
fn a_long_answer_is_whole_when_it_ends(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.finds_media();
    app.gets("chat", 3);
    app.opens("chat");
    let list = "- one ![Mine](/work/a.png)\n".repeat(800);
    app.writes_this("chat", &["\n\n", &list, "- the last word"]);
    let state = app.state("chat");
    let last = state.read_with(app.cx, |state, _| {
        state.model.as_ref().unwrap().items.last().unwrap().clone()
    });
    let shows = |app: &mut Shown| {
        app.draws();
        state.read_with(app.cx, |state, cx| {
            let shown = state.markdown[&last.id].read(cx).rendered_text();
            shown.as_str().contains("the last word")
        })
    };
    assert!(!shows(&mut app), "it isn't read for these few words");
    let ItemBody::AssistantMessage { text } = &last.body else {
        unreachable!()
    };
    app.has_said("chat", last.id.as_str(), text);
    assert!(shows(&mut app));
}
