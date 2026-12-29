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
                    target, pressed, ..
                } = body
                else {
                    return Ok(Response::Ok);
                };
                engine.borrow_mut().push((target.clone(), *pressed));
                is_allowed.set(is_allowed.get() || *pressed);
                let picture = MediaFound::File {
                    path: FILE.into(),
                    kind: MediaKind::Picture,
                    size: Some((300, 150)),
                };
                Ok(Response::Media {
                    found: match target.as_str() {
                        FILE => picture,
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

    fn answers(&mut self, name: &str, item: &str, text: &str) {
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
    app.answers(
        "chat",
        "one",
        &format!("Look ![Mine]({FILE}) here.\n\n- ![One]({ASKS})\n- ![Two]({BESIDE})\n"),
    );
    app.answers("chat", "two", &format!("![Gone]({GONE}) ![Page]({LINK})"));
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
    app.answers("other", "hidden", &format!("![Elsewhere]({ASKS})"));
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
