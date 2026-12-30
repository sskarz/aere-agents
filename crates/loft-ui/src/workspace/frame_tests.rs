// Changed for Aere Agents: new here.
//! Where things stand in the window: the edge of paper round it, the message box beside a project's panel, Cue on the box.

use super::project::{COORDINATOR, member};
use super::*;
use crate::workspace::{SIDEBAR_WIDTH, frame::EDGE};
use gpui::{Bounds, Pixels};
use loft_protocol::Thread;

const BOX: &str = "message box";
const PANEL: &str = "side panel";

impl Shown<'_> {
    fn place_of(&mut self, what: &'static str) -> Bounds<Pixels> {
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
        let coordinator = json!({"role": {"kind": "coordinator"}});
        let nothing = Snapshot::Thread {
            seq: 2,
            thread: member(COORDINATOR, "Coordinator", coordinator),
            turns: vec![],
            items: vec![],
            requests: vec![],
            queue: vec![],
            older: false,
            outline: vec![],
        };
        self.state(COORDINATOR)
            .update(self.cx, |state, cx| state.apply_snapshot(nothing, cx));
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
    let page = app.place_of("pane a");
    assert_eq!(page.left(), px(EDGE + SIDEBAR_WIDTH));
    assert_eq!(page.right(), px(1200. - EDGE));
    assert_eq!(page.bottom(), px(800. - EDGE));
    // (Its button comes with the pointer, but on a Mac.)
    app.hovers("sidebar-search");
    app.clicks("toggle-sidebar");
    app.plays(1_000);
    assert_eq!(app.place_of("pane a").left(), px(EDGE));
}

/// It covered half of it in a narrow window.
#[gpui::test]
fn a_projects_panel_makes_room_for_the_message_box(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_project(3, one());
    app.opens(COORDINATOR);
    let holds = |app: &mut Shown, width: f32| {
        app.is_wide(width);
        let (of, panel) = (app.place_of(BOX), app.place_of(PANEL));
        assert!(of.right() <= panel.left(), "{width}: {of:?}, {panel:?}");
        assert!(of.size.width >= px(230.), "{width}: {of:?}");
        assert!(of.left() > px(EDGE + SIDEBAR_WIDTH), "{width}: {of:?}");
    };
    for width in [880., 960., 1024., 1100., 1240., 1600.] {
        holds(&mut app, width);
    }
    // Once made as wide as it gets, too.
    app.store
        .update(app.cx, |store, _| store.beside.width = Some(600.));
    for width in [1600., 1024., 900.] {
        holds(&mut app, width);
    }
}

/// The box and what is under it are in the middle of what the panel leaves.
#[gpui::test]
fn a_new_projects_box_is_in_the_middle_of_what_is_left(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.shows_new_project(one());
    for width in [1024., 1240., 1600.] {
        app.is_wide(width);
        let (of, panel) = (app.place_of(BOX), app.place_of(PANEL));
        let left = of.left() - px(EDGE + SIDEBAR_WIDTH);
        let right = panel.left() - of.right();
        assert!(right > px(0.), "{width}: {of:?}, {panel:?}");
        assert!(near(left, right), "{width}: {left}, {right}");
        let (line, way) = (
            app.place_of("the folder line"),
            app.place_of("change in context"),
        );
        let middle = (line.left() + way.right()) / 2.;
        assert!(near(middle, of.center().x), "{width}: {middle}, {of:?}");
        assert!(line.top() >= of.bottom(), "{width}");
    }
}

#[gpui::test]
fn what_is_under_a_new_projects_box_leads_to_its_context(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.shows_new_project(one());
    let is_shown = |app: &Shown| {
        app.cx.read(|cx| {
            let view = app.view.read(cx);
            let tab = view.panel.read(cx).active_tab(cx);
            view.sides.is_out() && tab == Some(crate::panel::Tab::Context)
        })
    };
    assert!(!is_shown(&app));
    app.clicks("change in context");
    assert!(is_shown(&app));
    // Pressed again it stays, as it says where to go, not what to put away.
    app.clicks("change in context");
    assert!(is_shown(&app));
    // The panel put away comes back for it.
    app.clicks("hdr-panel");
    app.plays(1_000);
    assert!(!is_shown(&app));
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
    let seat = |app: &Shown| {
        let seat = app.cx.read(|cx| app.view.read(cx).cue.read(cx).seat());
        let seat = seat.expect("he has a place");
        (seat.x - seat.left, seat.right - seat.left, seat.scale)
    };
    app.shows_new_project(one());
    let (from_left, width, large) = seat(&app);
    assert!(
        (from_left - width / 2.).abs() < 1.,
        "{from_left} of {width}"
    );
    app.has_project(3, one());
    app.opens(COORDINATOR);
    // (In a narrow chat he isn't there.)
    app.is_wide(1_600.);
    let (from_left, _, small) = seat(&app);
    assert!((from_left - 54.).abs() < 1., "{from_left}");
    assert!(large > small * 1.5, "{large}, {small}");
}

/// On a Mac (or with `DRAWN` made true): they lie clear of all else, over dialogs too, and close the window.
#[gpui::test]
fn the_windows_own_buttons_can_always_be_pressed(cx: &mut TestAppContext) {
    if !crate::window_buttons::DRAWN {
        return;
    }
    const BUTTONS: [&str; 3] = ["window-close", "window-minimize", "window-zoom"];
    let mut app = Shown::new(cx);
    app.gets("a", 3);
    app.opens("a");
    app.plays(1_000);
    let last = |app: &mut Shown| {
        let all = BUTTONS.map(|button| app.place_of(button));
        assert!(all.windows(2).all(|two| two[0].right() < two[1].left()));
        all[2].right()
    };
    assert!(last(&mut app) < app.place_of("toggle-sidebar").left());
    app.clicks("toggle-sidebar");
    app.plays(1_000);
    assert!(last(&mut app) < app.place_of("show-sidebar").left());
    app.clicks("show-sidebar");
    app.plays(1_000);
    // With a dialog over everything.
    app.view.update_in(app.cx, |view, window, cx| {
        let store = view.store.clone();
        crate::palette::open_with(cx.entity(), &store, "", window, cx);
    });
    app.plays(1_000);
    let has_dialog = |window: &mut gpui::Window, cx: &mut App| {
        gpui_kit::component::WindowExt::has_active_dialog(window, cx)
    };
    assert!(app.cx.update(has_dialog));
    let at = app.place_of("window-close").center();
    app.cx.simulate_click(at, gpui::Modifiers::default());
    app.cx.run_until_parked();
    assert!(app.cx.windows().is_empty());
}
