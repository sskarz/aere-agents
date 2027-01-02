// Changed for Aere Agents: new here.
//! A design in the whole window: what its canvas says, and what the window does then.

use super::*;
use loft_protocol::{CanvasAsk, CanvasMode, CanvasSaid, DesignPart};

/// A design beside the coordinator's chat, its canvas on the screen.
fn designs<'a>(cx: &'a mut TestAppContext) -> (Shown<'a>, Engine) {
    let mut app = Shown::new(cx);
    let mut kept = artifacts(&["Shop"]);
    kept.kinds = vec!["design"];
    kept.frames = vec!["Home", "Checkout"];
    let engine = app.has_made(kept);
    app.shows_all_artifacts();
    app.clicks("artifact Shop");
    app.pictures_of("canvas");
    app.plays(1_000);
    asked(&engine);
    (app, engine)
}

impl Shown<'_> {
    fn canvas_says(&mut self, said: CanvasSaid) {
        self.says_on("canvas", said);
    }

    fn says_on(&mut self, page: &str, said: CanvasSaid) {
        let page = self.page_of(page);
        page.update(self.cx, |view, cx| {
            view.on_action(PageAction::Canvas { said }, cx)
        });
        self.draws();
    }

    /// Of the button with that name: the item so many down.
    fn picks_from(&mut self, menu: &'static str, keys: &str) {
        self.clicks(menu);
        self.cx.simulate_keystrokes(keys);
        self.plays(300);
    }
}

fn button() -> DesignPart {
    DesignPart {
        name: "Button on Checkout".into(),
        file: Some("Checkout.html".into()),
        frame: Some("Checkout".into()),
        line: "It is about a0, “Button”.".into(),
    }
}

fn sent(engine: &Engine) -> Vec<String> {
    let asked = asked(engine);
    let texts = asked.iter().filter_map(|r| match r {
        Request::SendMessage { text, .. } | Request::Enqueue { text, .. } => Some(text.clone()),
        _ => None,
    });
    let texts: Vec<_> = texts.collect();
    assert!(!texts.is_empty(), "{asked:?}");
    texts
}

#[gpui::test]
fn a_canvas_stays_while_new_versions_come(cx: &mut TestAppContext) {
    let (mut app, engine) = designs(cx);
    let is_open = |r: &Request| matches!(r, Request::ArtifactOpen { .. });
    let changes = |app: &mut Shown, version, by| {
        engine.borrow_mut().artifacts[0].1 = version;
        engine.borrow_mut().latest_by = by;
        app.has_changed(0, None);
        app.draws();
    };
    changes(&mut app, 2, Some("you"));
    assert!(!app.sees("version press"), "the person knows what they did");
    changes(&mut app, 3, None);
    assert!(app.sees("version press"));
    assert!(!asked(&engine).iter().any(is_open));
    // The one before is a page that stays as it is.
    app.clicks("version press");
    app.pictures(2);
    assert!(app.looks_at(2) && !app.looks_at_page("canvas"));
    assert!(!app.sees("comment"), "comments are of the latest");
}

#[gpui::test]
fn what_is_picked_goes_with_the_next_message(cx: &mut TestAppContext) {
    let (mut app, engine) = designs(cx);
    let part = Some(button());
    app.canvas_says(CanvasSaid::Picked { part: part.clone() });
    assert!(app.sees("picked part"));
    // Not with another tab in front, where nobody sees it.
    app.clicks("tab Threads");
    assert!(!app.sees("picked part"));
    app.clicks("tab Shop");
    app.canvas_says(CanvasSaid::Ask { part, text: None });
    app.plays(300);
    app.types("Make it red");
    app.cx.simulate_keystrokes("enter");
    app.draws();
    assert_eq!(sent(&engine), ["Make it red\n\nIt is about a0, “Button”."]);
    // Left out by the person.
    app.clicks("drop part");
    assert!(!app.sees("picked part"));
    let is_dropped = |r: &Request| {
        matches!(
            r,
            Request::ArtifactCanvas {
                ask: CanvasAsk::DropPick,
                ..
            }
        )
    };
    assert!(asked(&engine).iter().any(is_dropped));
}

#[gpui::test]
fn a_comment_on_a_canvas_goes_at_once(cx: &mut TestAppContext) {
    let (mut app, engine) = designs(cx);
    app.clicks("canvas mode comment");
    let takes = |r: &Request| {
        matches!(
            r,
            Request::ArtifactCanvas {
                ask: CanvasAsk::Mode {
                    mode: CanvasMode::Comment
                },
                ..
            }
        )
    };
    assert!(asked(&engine).iter().any(takes));
    assert!(!app.sees("comment layer"), "the canvas has it");
    let comment = |text: &str| CanvasSaid::Comment {
        anchor: json!({"design": {}}),
        text: text.into(),
    };
    app.canvas_says(comment("Bigger"));
    app.canvas_says(comment("Blue"));
    let ids = asked(&engine).into_iter().filter_map(|r| match r {
        Request::SendArtifactComments { comment_ids, .. } => Some(comment_ids),
        _ => None,
    });
    let one = |id: &str| vec![ArtifactCommentId(id.into())];
    assert_eq!(ids.collect::<Vec<_>>(), [one("Bigger"), one("Blue")]);
    app.canvas_says(CanvasSaid::ResolveComment {
        id: ArtifactCommentId("Bigger".into()),
    });
    assert_eq!(engine.borrow().comments.len(), 1);
    assert!(!app.sees("send comments"), "they have no tray");
}

#[gpui::test]
fn a_question_on_a_canvas_leaves_the_message_box_alone(cx: &mut TestAppContext) {
    let (mut app, engine) = designs(cx);
    app.canvas_says(CanvasSaid::Ask {
        part: Some(button()),
        text: Some("Why red?".into()),
    });
    let texts = asked(&engine).into_iter().filter_map(|r| match r {
        Request::AskAboutArtifact { text, .. } => Some(text),
        _ => None,
    });
    let text = "Why red?\n\nIt is about a0, “Button”.";
    assert_eq!(texts.collect::<Vec<_>>(), [text]);
    app.canvas_says(CanvasSaid::Picked {
        part: Some(button()),
    });
    // (And what was begun in it stays there.)
    app.canvas_says(CanvasSaid::Ask {
        part: Some(button()),
        text: None,
    });
    app.plays(300);
    app.types("Half a");
    app.canvas_says(CanvasSaid::Ask {
        part: None,
        text: Some("And blue?".into()),
    });
    let is_beside = |r: &Request| {
        matches!(r, Request::AskAboutArtifact { text, to: Some(to), .. }
            if text == "And blue?" && to.as_str() == COORDINATOR)
    };
    assert!(
        asked(&engine).iter().any(is_beside),
        "the chat beside it hears"
    );
    app.types(" thing");
    app.cx.simulate_keystrokes("enter");
    app.draws();
    assert_eq!(sent(&engine), ["Half a thing\n\nIt is about a0, “Button”."]);
}

#[gpui::test]
fn a_frame_is_played_and_its_links_followed(cx: &mut TestAppContext) {
    let (mut app, engine) = designs(cx);
    app.clicks("play");
    let plays = |r: &Request| {
        matches!(
            r,
            Request::ArtifactCanvas {
                ask: CanvasAsk::Play,
                ..
            }
        )
    };
    assert!(asked(&engine).iter().any(plays));
    app.canvas_says(CanvasSaid::Play {
        file: "Home.html".into(),
        width: 390,
    });
    assert!(app.looks_at_page("canvas"), "until the page is there");
    app.pictures_of("play1 Home.html");
    assert!(!app.looks_at_page("canvas"));
    assert!(!app.sees("comment") && app.sees("page width"));
    // It goes to another frame by itself: the page stays.
    app.says_on(
        "play1 Home.html",
        CanvasSaid::Plays {
            file: "Checkout.html".into(),
        },
    );
    assert!(app.looks_at_page("play1 Home.html"));
    // The agent's next version of that frame.
    engine.borrow_mut().artifacts[0].1 = 2;
    app.has_changed(0, None);
    app.pictures_of("play2 Checkout.html");
    app.clicks("artifact page");
    app.cx.simulate_keystrokes("escape");
    app.draws();
    app.pictures_of("canvas");
    assert!(app.sees("canvas mode comment") && !app.sees("page width"));
}

/// (It never left the engine's browser: another window has it open, or it was only just closed.)
#[gpui::test]
fn a_canvas_that_was_open_says_what_is_picked(cx: &mut TestAppContext) {
    let (mut app, engine) = designs(cx);
    app.canvas_says(CanvasSaid::Picked {
        part: Some(button()),
    });
    assert!(app.sees("picked part"));
    app.canvas_says(CanvasSaid::Play {
        file: "Home.html".into(),
        width: 390,
    });
    app.pictures_of("play1 Home.html");
    assert!(!app.sees("picked part"));
    engine.borrow_mut().canvas = vec![
        CanvasSaid::Picked {
            part: Some(button()),
        },
        CanvasSaid::Tool { is_comment: false },
    ];
    app.clicks("play");
    app.pictures_of("canvas");
    app.draws();
    assert!(app.sees("picked part"));
    // The version that shows already, picked once more, changes nothing.
    app.picks_from("versions", "down enter");
    assert!(app.sees("picked part") && app.looks_at_page("canvas"));
}

#[gpui::test]
fn only_a_command_goes_without_what_is_picked(cx: &mut TestAppContext) {
    let (mut app, engine) = designs(cx);
    let says = |app: &mut Shown, words: &str| {
        app.canvas_says(CanvasSaid::Ask {
            part: Some(button()),
            text: None,
        });
        app.plays(300);
        app.types(words);
        app.cx.simulate_keystrokes("escape enter");
        app.draws();
    };
    says(&mut app, "/tmp/plan.md says red");
    assert_eq!(
        sent(&engine),
        ["/tmp/plan.md says red\n\nIt is about a0, “Button”."]
    );
}

#[test]
fn a_message_that_was_taken_back_says_it_once() {
    use crate::project::design::with_part;
    let part = Some(button());
    let once = with_part("Red".into(), part.as_ref());
    assert_eq!(with_part(once.clone(), part.as_ref()), once);
    assert_eq!(with_part(String::new(), part.as_ref()), button().line);
}

/// The page's own browser can't see that the person went on to write a message.
#[gpui::test]
fn a_canvas_hears_that_the_keys_went_elsewhere(cx: &mut TestAppContext) {
    let (mut app, engine) = designs(cx);
    app.cx.update(|window, _| window.activate_window());
    app.clicks("canvas mode comment");
    asked(&engine);
    app.canvas_says(CanvasSaid::Ask {
        part: Some(button()),
        text: None,
    });
    app.plays(300);
    let rests = |r: &Request| {
        matches!(
            r,
            Request::ArtifactCanvas {
                ask: CanvasAsk::Rest,
                ..
            }
        )
    };
    assert!(asked(&engine).iter().any(rests));
}

#[gpui::test]
fn escape_on_a_canvas_closes_it(cx: &mut TestAppContext) {
    let (mut app, _) = designs(cx);
    app.canvas_says(CanvasSaid::Escape);
    app.plays(300);
    assert!(!app.sees("tab Shop") && !app.looks_at_page("canvas"));
}

#[gpui::test]
fn a_document_is_typed_in_where_it_stands(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let mut kept = artifacts(&["Plan"]);
    kept.kinds = vec!["doc"];
    let engine = app.has_made(kept);
    app.shows_all_artifacts();
    app.clicks("artifact Plan");
    app.pictures_of("canvas");
    app.plays(1_000);
    asked(&engine);
    let is_open = |r: &Request| matches!(r, Request::ArtifactOpen { .. });
    // What the person types isn't news to them, what an agent does is; the page stays.
    for (version, by, is_news) in [(2, Some("you"), false), (3, None, true)] {
        engine.borrow_mut().artifacts[0].1 = version;
        engine.borrow_mut().latest_by = by;
        app.has_changed(0, None);
        app.draws();
        assert_eq!(app.sees("version press"), is_news, "v{version}");
    }
    assert!(!asked(&engine).iter().any(is_open));
    // Words that are picked go along.
    let line = "What I picked in a0: the words “Sow the peas.” in “doc.md”";
    let part = Some(DesignPart {
        name: "“Sow the peas.”".into(),
        file: Some("doc.md".into()),
        frame: None,
        line: line.into(),
    });
    app.canvas_says(CanvasSaid::Picked { part: part.clone() });
    assert!(app.sees("picked part"));
    app.canvas_says(CanvasSaid::Ask { part, text: None });
    app.plays(300);
    app.types("Shorter");
    app.cx.simulate_keystrokes("enter");
    app.draws();
    assert_eq!(sent(&engine), [format!("Shorter\n\n{line}")]);
    // It has the comments of any other artifact, on the version that stands there, and nothing to play.
    assert!(!app.sees("play"));
    app.clicks("comment");
    app.clicks("comment layer");
    app.types("Which peas?");
    app.clicks("keep comment");
    let made_on = asked(&engine).into_iter().find_map(|r| match r {
        Request::AddArtifactComment { version, .. } => Some(version),
        _ => None,
    });
    assert_eq!(made_on, Some(3));
    // An earlier version is a page of its own, and nothing in it is picked.
    app.clicks("version press");
    app.pictures(2);
    assert!(app.looks_at(2) && !app.looks_at_page("canvas"));
    assert!(!app.sees("picked part"));
}

/// Three slides, shown on the whole screen from the second.
fn shown_slides<'a>(cx: &'a mut TestAppContext) -> (Shown<'a>, Engine) {
    let mut app = Shown::new(cx);
    let mut kept = artifacts(&["Talk"]);
    kept.kinds = vec!["slides"];
    kept.frames = vec!["One", "Two", "Three"];
    let engine = app.has_made(kept);
    app.shows_all_artifacts();
    app.clicks("artifact Talk");
    app.pictures_of("canvas");
    app.plays(1_000);
    app.clicks("play");
    app.canvas_says(CanvasSaid::Play {
        file: "Two.html".into(),
        width: 1280,
    });
    app.pictures_of("play1 Two.html");
    (app, engine)
}

/// The one the canvas was told to go to.
fn went_to(engine: &Engine) -> Vec<String> {
    let asked = asked(engine).into_iter();
    let slides = asked.filter_map(|r| match r {
        Request::ArtifactCanvas {
            ask: CanvasAsk::Slide { file },
            ..
        } => Some(file),
        _ => None,
    });
    slides.collect()
}

#[gpui::test]
fn slides_are_turned_by_keys_and_end_where_they_were(cx: &mut TestAppContext) {
    let (mut app, engine) = shown_slides(cx);
    assert!(app.sees("slides"));
    asked(&engine);
    app.cx.simulate_keystrokes("right");
    app.draws();
    // The one before stands until the next can be seen.
    assert!(app.looks_at_page("play1 Two.html"));
    app.pictures_of("play1 Three.html");
    app.draws();
    assert!(!app.looks_at_page("play1 Two.html"));
    // It stays at the last, and what a clicker sends turns them, too.
    app.cx.simulate_keystrokes("space pagedown right");
    app.draws();
    assert!(app.looks_at_page("play1 Three.html"));
    app.cx.simulate_keystrokes("pageup");
    app.draws();
    app.pictures_of("play1 Two.html");
    app.cx.simulate_keystrokes("home");
    app.draws();
    app.pictures_of("play1 One.html");
    app.cx.simulate_keystrokes("left");
    app.draws();
    assert!(app.sees("slides") && app.looks_at_page("play1 One.html"));
    assert_eq!(went_to(&engine), [""; 0]);
    app.cx.simulate_keystrokes("end");
    app.draws();
    app.pictures_of("play1 Three.html");
    app.cx.simulate_keystrokes("escape");
    app.plays(300);
    assert!(!app.sees("slides") && app.looks_at_page("canvas"));
    assert_eq!(went_to(&engine), ["Three.html"]);
}

#[gpui::test]
fn a_click_turns_a_slide_unless_it_is_the_slides_own(cx: &mut TestAppContext) {
    let (mut app, engine) = shown_slides(cx);
    engine.borrow_mut().takes_presses = true;
    app.clicks("slides");
    app.plays(300);
    assert!(app.looks_at_page("play1 Two.html") && !app.looks_at_page("play1 Three.html"));
    // It is a link to another, which is the last.
    let file = "Three.html".into();
    app.says_on("play1 Two.html", CanvasSaid::Plays { file });
    engine.borrow_mut().takes_presses = false;
    app.clicks("slides");
    app.plays(300);
    assert!(app.looks_at_page("play1 Two.html") && !app.looks_at_page("play1 Three.html"));
    app.cx.simulate_keystrokes("home");
    app.draws();
    app.pictures_of("play1 One.html");
    app.clicks("slides");
    app.plays(300);
    app.pictures_of("play1 Two.html");
    assert!(app.sees("slides") && !app.looks_at_page("play1 One.html"));
}

#[gpui::test]
fn a_page_that_is_no_slide_is_left_for_the_next_one(cx: &mut TestAppContext) {
    // (It begins at the second one.)
    let (mut app, engine) = shown_slides(cx);
    engine.borrow_mut().is_new_each_time = true;
    let elsewhere = |app: &mut Shown, from: &str| {
        let file = "notes/more.html".into();
        app.says_on(from, CanvasSaid::Plays { file });
        app.draws();
    };
    let turns = |app: &mut Shown, key: &str, to: &str| {
        app.cx.simulate_keystrokes(key);
        app.draws();
        app.pictures_of(to);
    };
    // Back is to the slide that led there, and on is to the one after it.
    elsewhere(&mut app, "play1 Two.html");
    turns(&mut app, "left", "play1 Two.html 2");
    elsewhere(&mut app, "play1 Two.html 2");
    turns(&mut app, "right", "play1 Three.html");
    // The link comes too late: the person has turned already.
    turns(&mut app, "left", "play1 Two.html 3");
    app.cx.simulate_keystrokes("right");
    elsewhere(&mut app, "play1 Two.html 3");
    app.pictures_of("play1 Three.html 2");
    app.draws();
    turns(&mut app, "left", "play1 Two.html 4");
    // A late link to a slide turns nothing either.
    app.cx.simulate_keystrokes("right");
    let file = "One.html".into();
    app.says_on("play1 Two.html 4", CanvasSaid::Plays { file });
    app.draws();
    app.pictures_of("play1 Three.html 3");
    turns(&mut app, "left", "play1 Two.html 5");
    assert!(!app.looks_at_page("play1 One.html"));
    app.cx.simulate_keystrokes("escape");
    app.plays(300);
    assert_eq!(went_to(&engine), ["Two.html"]);
}

#[gpui::test]
fn slides_have_nothing_to_build(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let mut kept = artifacts(&["Talk"]);
    kept.kinds = vec!["slides"];
    let engine = app.has_made(kept);
    app.shows_all_artifacts();
    app.clicks("artifact Talk");
    app.pictures_of("canvas");
    app.plays(1_000);
    assert!(!app.sees("build"));
    // None is there yet.
    app.canvas_says(CanvasSaid::Play {
        file: "One.html".into(),
        width: 1280,
    });
    app.plays(300);
    assert!(!app.sees("slides"));
    assert_eq!(went_to(&engine), [""; 0]);
}

#[gpui::test]
fn slides_that_are_passed_over_are_never_opened(cx: &mut TestAppContext) {
    use crate::items::built;
    let (mut app, engine) = shown_slides(cx);
    let opened = |engine: &Engine| {
        let asked = asked(engine).into_iter();
        let played = asked.filter_map(|r| match r {
            Request::ArtifactOpen { play, .. } => play,
            _ => None,
        });
        played.collect::<Vec<_>>()
    };
    opened(&engine);
    // Present is pressed twice.
    app.canvas_says(CanvasSaid::Play {
        file: "One.html".into(),
        width: 1280,
    });
    app.plays(300);
    assert_eq!(opened(&engine), [""; 0]);
    built::is_on_its_way();
    for key in ["home", "right", "end"] {
        app.cx.simulate_keystrokes(key);
        app.draws();
    }
    built::arrives();
    app.draws();
    app.draws();
    assert_eq!(opened(&engine), ["One.html", "Three.html"]);
    app.pictures_of("play1 Three.html");
    // It ends while one is on its way: nobody else would close that.
    built::is_on_its_way();
    app.cx.simulate_keystrokes("home");
    app.draws();
    app.cx.simulate_keystrokes("escape");
    app.plays(300);
    assert!(!app.sees("slides"));
    built::arrives();
    app.draws();
    let id = PageId("play1 One.html".into());
    let asked = asked(&engine);
    assert!(asked.contains(&Request::PageClose { id }), "{asked:?}");
}

#[gpui::test]
fn unified_canvas_modes_and_page_tabs_switch_cleanly(cx: &mut TestAppContext) {
    let (mut app, engine) = designs(cx);
    assert!(app.sees("canvas mode interact"));
    assert!(app.sees("canvas mode edit"));
    assert!(app.sees("canvas mode comment"));

    app.clicks("canvas mode edit");
    assert!(asked(&engine).iter().any(|r| matches!(
        r,
        Request::ArtifactCanvas {
            ask: CanvasAsk::Mode {
                mode: CanvasMode::Edit
            },
            ..
        }
    )));

    // Reporting 2+ design.json pages reveals the tab bar and switches active page.
    app.canvas_says(CanvasSaid::Page {
        page: Some("Mac".into()),
        pages: vec!["Mac".into(), "iPhone".into(), "Rust".into()],
    });
    assert!(app.sees("design page Mac"));
    assert!(app.sees("design page iPhone"));
    assert!(app.sees("design page Rust"));

    app.clicks("design page iPhone");
    assert!(asked(&engine).iter().any(|r| matches!(
        r,
        Request::ArtifactCanvas {
            ask: CanvasAsk::Page { page },
            ..
        } if page == "iPhone"
    )));

    // Fewer than two pages hides the tab bar again.
    app.canvas_says(CanvasSaid::Page {
        page: None,
        pages: vec!["Only".into()],
    });
    assert!(!app.sees("design page Mac"));
}

#[test]
fn palette_helpers_handle_counts_offset_and_zoom() {
    use crate::project::mode_palette::{DOCK_BOTTOM, palette_comment_count, zoom_percent};
    use loft_protocol::{ArtifactComment, ArtifactCommentSent};

    let unsent = ArtifactComment {
        id: ArtifactCommentId("c1".into()),
        version: 1,
        place: "On card".into(),
        short_place: "Card".into(),
        body: "Tighten spacing".into(),
        at_ms: 0,
        sent: None,
    };
    let sent = ArtifactComment {
        id: ArtifactCommentId("c2".into()),
        sent: Some(ArtifactCommentSent {
            to: "coordinator".into(),
            at_ms: 1,
            is_on_its_way: false,
        }),
        ..unsent.clone()
    };
    let comments = [unsent, sent];
    // Designs resolve comments by deleting them; docs count only unsent comments.
    assert_eq!(palette_comment_count(true, &comments), 2);
    assert_eq!(palette_comment_count(false, &comments), 1);

    // The a26 dock sits at the same bottom in every mode: the legacy canvas `.tools` bar is gone.
    assert_eq!(DOCK_BOTTOM, 16.);

    assert_eq!(zoom_percent(1.0), 100);
    assert_eq!(zoom_percent(1.25), 125);
    assert_eq!(zoom_percent(f32::NAN), 100);
    assert_eq!(zoom_percent(0.05), 5);
    assert_eq!(zoom_percent(0.01), 3);
    assert_eq!(zoom_percent(99.0), 1000);
}

#[gpui::test]
fn floating_mode_palette_renders_on_design(cx: &mut TestAppContext) {
    let (mut app, engine) = designs(cx);
    assert!(app.sees("canvas mode palette"));
    assert!(app.sees("canvas mode interact"));
    assert!(app.sees("canvas mode edit"));
    assert!(app.sees("canvas mode comment"));
    assert!(app.sees("canvas zoom pill"));
    assert!(app.sees("canvas zoom fit"));

    // Live canvas zoom messages (buttons, wheel, pinch, fit) update the standalone zoom pill.
    app.canvas_says(CanvasSaid::Zoom { zoom: 1.25 });
    assert!(app.sees("canvas zoom 125%"));
    assert!(!app.sees("canvas zoom fit"));
    app.canvas_says(CanvasSaid::Zoom { zoom: 0.05 });
    assert!(app.sees("canvas zoom 5%"));

    // Fit and the 50 / 100 / 200 presets are in the pill's menu.
    app.picks_from("canvas zoom pill", "down enter");
    app.picks_from("canvas zoom pill", "down down enter");
    let asks: Vec<CanvasAsk> = asked(&engine)
        .into_iter()
        .filter_map(|r| match r {
            Request::ArtifactCanvas { ask, .. } => Some(ask),
            _ => None,
        })
        .collect();
    assert_eq!(
        asks,
        [CanvasAsk::Zoom { by: 0 }, CanvasAsk::ZoomTo { percent: 50 }]
    );
}

const _: () = assert!(crate::project::design_chrome::ACTION_SIDE >= 24.);

#[test]
fn a26_top_bar_actions_are_fixed_squares_with_room_for_their_glyph() {
    // A 16pt glyph in a fixed square with breathing room on both sides: `low()`'s 9px horizontal
    // padding inside a 24px icon button left only a 6px clipped sliver.
    let chrome = include_str!("design_chrome.rs");
    for button in [
        "buttons::glyph(\"design-dials\")",
        "buttons::glyph(\"artifact-share\")",
        "buttons::glyph(\"artifact-full-page\")",
        "buttons::glyph(\"artifact-more\")",
    ] {
        assert!(chrome.contains(button), "missing {button}");
    }
    assert!(chrome.contains("action(self.play_button(cx))"));
    assert!(!chrome.contains(".low().icon("));
}

#[gpui::test]
fn design_top_bar_actions_never_clip_with_long_titles(cx: &mut TestAppContext) {
    use crate::project::design_chrome::ACTION_SIDE;
    const LONG: &str = "A very long design title that keeps going and going so the top bar must truncate it instead of squeezing the action icons";
    let mut app = Shown::new(cx);
    let mut kept = artifacts(&[LONG]);
    kept.kinds = vec!["design"];
    kept.frames = vec!["Home", "Checkout"];
    let _engine = app.has_made(kept);
    app.shows_all_artifacts();
    let card: &'static str = Box::leak(format!("artifact {LONG}").into_boxed_str());
    app.clicks(card);
    app.pictures_of("canvas");
    app.plays(1_000);
    app.canvas_says(CanvasSaid::Dials { count: 2 });

    for width in [1024., 1240., 1600.] {
        app.cx.simulate_resize(size(px(width), px(800.)));
        app.draws();
        let title = app.cx.debug_bounds("versions").expect("versions menu");
        let play = app.cx.debug_bounds("play").expect("play");
        let dials = app.cx.debug_bounds("dials").expect("dials");
        let share = app.cx.debug_bounds("share").expect("share");
        let more = app.cx.debug_bounds("more").expect("more");
        for (name, b) in [
            ("play", play),
            ("dials", dials),
            ("share", share),
            ("more", more),
        ] {
            assert!(
                (f32::from(b.size.width) - ACTION_SIDE).abs() < 0.5,
                "{name} width {} at {width}",
                f32::from(b.size.width)
            );
            assert!(
                (f32::from(b.size.height) - ACTION_SIDE).abs() < 0.5,
                "{name} height {} at {width}",
                f32::from(b.size.height)
            );
            assert!(
                b.left() >= px(0.) && b.right() <= px(width),
                "{name} leaves the window at {width}: {b:?}"
            );
            assert!(
                b.top() >= px(0.) && b.bottom() <= px(800.),
                "{name} leaves the top bar at {width}: {b:?}"
            );
        }
        assert!(
            title.left() >= px(0.),
            "title leaves the window at {width}: {title:?}"
        );
        assert!(
            title.right() <= play.left(),
            "title runs into Play at {width}: {title:?} {play:?}"
        );
        assert!(
            f32::from(title.size.width) >= 120.,
            "title squeezed to {} at {width}",
            f32::from(title.size.width)
        );
        assert!(
            play.right() <= dials.left()
                && dials.right() <= share.left()
                && share.right() <= more.left(),
            "actions overlap at {width}"
        );
    }
}

#[gpui::test]
fn floating_design_dock_keeps_the_same_bottom_in_every_mode(cx: &mut TestAppContext) {
    use crate::project::mode_palette::DOCK_BOTTOM;
    let (mut app, _engine) = designs(cx);
    let gap = |app: &mut Shown| {
        let stage = app.cx.debug_bounds("artifact page").expect("stage");
        let dock = app.cx.debug_bounds("canvas mode palette").expect("dock");
        f32::from(stage.bottom() - dock.bottom())
    };
    assert!((gap(&mut app) - DOCK_BOTTOM).abs() < 0.5, "Interact");
    app.clicks("canvas mode edit");
    assert!((gap(&mut app) - DOCK_BOTTOM).abs() < 0.5, "Edit");
    app.clicks("canvas mode comment");
    assert!((gap(&mut app) - DOCK_BOTTOM).abs() < 0.5, "Comment");
}

#[gpui::test]
fn design_dock_undo_redo_dispatch_and_enabled_state(cx: &mut TestAppContext) {
    let (mut app, engine) = designs(cx);
    let asks = |engine: &Engine| -> Vec<CanvasAsk> {
        asked(engine)
            .into_iter()
            .filter_map(|request| match request {
                Request::ArtifactCanvas { ask, .. } => Some(ask),
                _ => None,
            })
            .collect()
    };
    // Undo/redo stay out of the dock outside Edit mode.
    assert!(!app.sees("canvas-undo off") && !app.sees("canvas-redo off"));
    app.clicks("canvas mode edit");
    assert!(asks(&engine).contains(&CanvasAsk::Mode {
        mode: CanvasMode::Edit
    }));
    // With no history both are dimmed and inert.
    assert!(app.sees("canvas-undo off") && app.sees("canvas-redo off"));
    app.clicks("canvas-undo off");
    app.clicks("canvas-redo off");
    assert!(
        !asks(&engine)
            .iter()
            .any(|ask| matches!(ask, CanvasAsk::Undo | CanvasAsk::Redo))
    );
    // History from the canvas enables them and dispatches the right ask.
    app.canvas_says(CanvasSaid::History {
        can_undo: true,
        can_redo: false,
    });
    assert!(app.sees("canvas-undo on") && app.sees("canvas-redo off"));
    app.clicks("canvas-undo on");
    assert!(asks(&engine).contains(&CanvasAsk::Undo));
    app.canvas_says(CanvasSaid::History {
        can_undo: false,
        can_redo: true,
    });
    assert!(app.sees("canvas-undo off") && app.sees("canvas-redo on"));
    app.clicks("canvas-redo on");
    assert!(asks(&engine).contains(&CanvasAsk::Redo));
    // Comment mode hides them again.
    app.clicks("canvas mode comment");
    assert!(!app.sees("canvas-undo off") && !app.sees("canvas-redo on"));
}

#[gpui::test]
fn design_top_bar_dials_button_follows_the_canvas(cx: &mut TestAppContext) {
    let (mut app, engine) = designs(cx);
    assert!(!app.sees("dials"));
    app.canvas_says(CanvasSaid::Dials { count: 2 });
    assert!(app.sees("dials"));
    app.clicks("dials");
    let asks: Vec<CanvasAsk> = asked(&engine)
        .into_iter()
        .filter_map(|r| match r {
            Request::ArtifactCanvas { ask, .. } => Some(ask),
            _ => None,
        })
        .collect();
    assert!(asks.contains(&CanvasAsk::Dials), "{asks:?}");
    app.canvas_says(CanvasSaid::Dials { count: 0 });
    assert!(!app.sees("dials"));
}

#[gpui::test]
fn replacing_canvas_resets_zoom_readout_to_fit_until_zoom_event(cx: &mut TestAppContext) {
    let (mut app, engine) = designs(cx);
    app.canvas_says(CanvasSaid::Zoom { zoom: 1.25 });
    assert!(app.sees("canvas zoom 125%"));

    // Enter playback and return to a live canvas whose Say reply omits zoom.
    app.canvas_says(CanvasSaid::Play {
        file: "Home.html".into(),
        width: 390,
    });
    app.pictures_of("play1 Home.html");
    engine.borrow_mut().canvas.clear();
    app.clicks("play");
    app.pictures_of("canvas");
    app.draws();

    assert!(app.sees("canvas zoom fit"));
    assert!(!app.sees("canvas zoom 125%"));

    app.canvas_says(CanvasSaid::Zoom { zoom: 0.8 });
    assert!(app.sees("canvas zoom 80%"));
    assert!(!app.sees("canvas zoom fit"));
}

#[gpui::test]
fn floating_mode_palette_hides_on_slides(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let mut kept = artifacts(&["Deck"]);
    kept.kinds = vec!["slides"];
    kept.frames = vec!["One", "Two"];
    app.has_made(kept);
    app.shows_all_artifacts();
    app.clicks("artifact Deck");
    app.pictures_of("canvas");
    app.plays(1_000);
    // Slides are not an interactive board: no floating dock or zoom pill over them.
    assert!(!app.sees("canvas mode palette"));
    assert!(!app.sees("canvas mode interact"));
    assert!(!app.sees("canvas mode edit"));
    assert!(!app.sees("canvas mode comment"));
    assert!(!app.sees("canvas-zoom-reset"));
    assert!(!app.sees("canvas zoom pill"));
}

#[gpui::test]
fn an_empty_design_shows_no_dock_or_zoom_pill(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let mut kept = artifacts(&["Blank"]);
    kept.kinds = vec!["design"];
    app.has_made(kept);
    app.shows_all_artifacts();
    app.clicks("artifact Blank");
    app.pictures_of("canvas");
    app.plays(1_000);
    assert!(!app.sees("canvas mode palette"));
    assert!(!app.sees("canvas zoom pill"));
}
