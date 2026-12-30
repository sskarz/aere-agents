// Changed for Aere Agents: new here.
//! Where things stand in the window: the edge of paper round it, the message box beside a project's panel, Cue on the box.

use super::project::{COORDINATOR, member};
use super::*;
use crate::workspace::{SIDEBAR_WIDTH, frame::EDGE};
use gpui::{Bounds, Pixels};
use loft_protocol::Thread;

const BOX: &str = "message box";

impl Shown<'_> {
    fn stands(&mut self, what: &'static str) -> Bounds<Pixels> {
        let bounds = self.cx.debug_bounds(what);
        bounds.unwrap_or_else(|| panic!("{what} isn't there"))
    }

    fn is_wide(&mut self, width: f32) {
        self.cx.simulate_resize(size(px(width), px(800.)));
        self.plays(1_000);
    }

    /// A project's page with threads, before anything was said to its coordinator.
    fn shows_new_project(&mut self, threads: Vec<Thread>) {
        self.has_project(3, threads);
        self.state(COORDINATOR).update(self.cx, |state, cx| {
            let model = state.model.as_mut().unwrap();
            model.items.clear();
            model.turns.clear();
            model.thread.status = loft_protocol::ThreadStatus::Idle;
            cx.notify();
        });
        self.opens(COORDINATOR);
        self.plays(1_000);
    }
}

fn one() -> Vec<Thread> {
    vec![member(
        "one",
        "One",
        json!({"status": "running", "updated_at_ms": 1}),
    )]
}

/// As near as a pixel.
fn near(a: Pixels, b: Pixels) -> bool {
    f32::from(a - b).abs() <= 1.
}

#[gpui::test]
fn the_page_stands_in_an_edge_of_paper(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.gets("a", 3);
    app.opens("a");
    let page = app.stands("pane a");
    assert_eq!(page.left(), px(EDGE + SIDEBAR_WIDTH));
    assert_eq!(page.right(), px(1200. - EDGE));
    assert_eq!(page.bottom(), px(800. - EDGE));
}

/// It covered half of it in a narrow window.
#[gpui::test]
fn a_projects_panel_never_covers_the_message_box(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, one());
    app.opens(COORDINATOR);
    for width in [1024., 1100., 1240., 1600., 1024.] {
        app.is_wide(width);
        let (of, panel) = (app.stands(BOX), app.stands("project thread One"));
        assert!(of.right() <= panel.left(), "{width}: {of:?}, {panel:?}");
        assert!(of.size.width >= px(260.), "{width}: {of:?}");
        assert!(of.left() > px(EDGE + SIDEBAR_WIDTH), "{width}: {of:?}");
    }
}

/// The box and what is under it are in the middle of what the panel leaves.
#[gpui::test]
fn a_new_projects_box_is_in_the_middle_of_what_is_left(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.shows_new_project(one());
    for width in [1024., 1240., 1600.] {
        app.is_wide(width);
        let (of, panel) = (app.stands(BOX), app.stands("project thread One"));
        let left = of.left() - px(EDGE + SIDEBAR_WIDTH);
        assert!(of.right() <= panel.left(), "{width}: {of:?}, {panel:?}");
        let right = panel.left() - of.right();
        assert!((left - right).abs() <= px(24.), "{width}: {left}, {right}");
        let under = app.stands("where threads work");
        assert!(near(under.center().x, of.center().x), "{width}");
        assert!(under.top() >= of.bottom(), "{width}");
    }
}

#[gpui::test]
fn what_is_under_a_new_projects_box_leads_to_its_context(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.shows_new_project(one());
    let is_shown = |app: &Shown| {
        let shown = |cx: &App| app.view.read(cx).panel.read(cx).active_tab(cx);
        app.cx.read(shown) == Some(crate::panel::Tab::Context)
    };
    assert!(!is_shown(&app));
    app.clicks("change in context");
    assert!(is_shown(&app));
    // Pressed again it stays, as it says where to go, not what to put away.
    app.clicks("change in context");
    assert!(is_shown(&app));
    // Once something was said, the line is gone.
    app.has_project(3, one());
    app.opens(COORDINATOR);
    assert!(!app.sees("where threads work"));
}

/// Large and in the middle over a new chat's box, small and at the left over a running one's.
#[gpui::test]
fn cue_stands_where_todays_app_has_him(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.shows_new_project(one());
    let of = app.stands(BOX);
    assert!(near(app.cue().0.x, of.center().x), "{:?}", app.cue().0);
    app.has_project(3, one());
    app.opens(COORDINATOR);
    app.plays(1_000);
    let of = app.stands(BOX);
    let from_left = app.cue().0.x - of.left();
    assert!(near(from_left, px(54.)), "{from_left}");
}
