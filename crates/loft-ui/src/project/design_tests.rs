// Changed for Aere Agents: new here.
//! A design in the whole window: what its canvas says, and what the window does then.

use super::*;
use loft_protocol::{CanvasAsk, CanvasSaid, DesignPart};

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
    app.clicks("comment");
    let takes = |r: &Request| {
        matches!(
            r,
            Request::ArtifactCanvas {
                ask: CanvasAsk::Tool { is_comment: true },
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
    assert!(app.sees("comment") && !app.sees("page width"));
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
    app.clicks("comment");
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
fn a_design_is_built_from_the_frames_that_are_ticked(cx: &mut TestAppContext) {
    let (mut app, engine) = designs(cx);
    app.has_agents();
    let built = |engine: &Engine| {
        asked(engine).into_iter().find_map(|r| match r {
            Request::BuildDesign {
                files, project_id, ..
            } => Some((files, project_id)),
            _ => None,
        })
    };
    let project = Some(loft_protocol::ProjectId("p".into()));
    // (The last but one of what Share has.)
    app.picks_from("share", "up up enter");
    assert!(app.sees("build frame 1"));
    app.clicks("start build");
    let both = vec!["Home.html".to_owned(), "Checkout.html".into()];
    assert_eq!(built(&engine), Some((both, project.clone())));
    // (The notice that it started lies over the button.)
    app.waits(20_000);
    assert!(!app.sees("start build"));
    // Only what is picked, at first.
    app.canvas_says(CanvasSaid::Picked {
        part: Some(button()),
    });
    app.picks_from("share", "up up enter");
    app.clicks("start build");
    assert_eq!(
        built(&engine),
        Some((vec!["Checkout.html".into()], project))
    );
    app.waits(20_000);
    app.picks_from("share", "up up enter");
    app.clicks("build frame 1");
    app.clicks("start build");
    assert_eq!(built(&engine), None, "nothing is ticked");
}

#[gpui::test]
fn a_design_becomes_the_house_style(cx: &mut TestAppContext) {
    let (mut app, engine) = designs(cx);
    app.picks_from("more", "down down enter");
    assert!(engine.borrow().is_style);
    app.picks_from("more", "down down enter");
    assert!(!engine.borrow().is_style);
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
fn slides_have_no_house_style_and_nothing_to_build(cx: &mut TestAppContext) {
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
