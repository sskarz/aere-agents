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
    app.clicks("play");
    app.pictures_of("canvas");
    assert!(app.sees("comment") && !app.sees("page width"));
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
