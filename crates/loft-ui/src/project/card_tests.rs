// Changed for Aere Agents: new here.
//! A project's settings, the card over its window.

use super::*;
use crate::items::built;
use crate::settings::project_card::Page;
use loft_protocol::ProjectId;

/// From its page's name: past the other pages, New Note and the ×.
const TO_THE_FIRST_NOTE: &str = "tab tab tab tab tab tab";

impl Shown<'_> {
    fn presses_beside(&mut self) {
        let card = self.cx.debug_bounds("project settings").unwrap();
        let at = gpui::point(card.left() / 2., card.center().y);
        self.cx.simulate_click(at, gpui::Modifiers::default());
        self.settles();
    }

    /// The second press of a double-click.
    fn clicks_again(&mut self, name: &'static str) {
        let position = self.cx.debug_bounds(name).unwrap().center();
        let (button, modifiers) = (gpui::MouseButton::Left, gpui::Modifiers::default());
        self.cx.simulate_event(gpui::MouseDownEvent {
            position,
            modifiers,
            button,
            click_count: 2,
            first_mouse: false,
        });
        self.cx.simulate_event(gpui::MouseUpEvent {
            position,
            modifiers,
            button,
            click_count: 2,
        });
        self.settles();
    }

    /// Its window is one of the app's.
    fn is_known(&mut self) {
        let store = self.store.downgrade();
        (self.cx).update(|window, cx| crate::windows::testing::is_open(window, store, cx));
    }

    /// The person goes to another app. What they are told of there.
    fn is_left(&mut self) -> crate::attention::testing::Seen {
        let seen = (self.cx).update(|_, cx| crate::attention::testing::on_paper(cx));
        self.is_known();
        self.cx.deactivate_window();
        self.cx.run_until_parked();
        seen
    }

    fn is_set_up(&mut self) -> bool {
        self.sees("project settings")
    }

    /// Someone, here or elsewhere, changed the project.
    fn becomes(&mut self, change: impl FnOnce(&mut Vec<loft_protocol::Project>)) {
        self.store.update(self.cx, |store, cx| {
            change(&mut store.workspace.projects);
            cx.notify();
        });
        self.settles();
    }
}

fn names(requests: &[Request]) -> Vec<&str> {
    let names = requests.iter().filter_map(|request| match request {
        Request::RenameProject { name, .. } => Some(name.as_str()),
        _ => None,
    });
    names.collect()
}

#[gpui::test]
fn the_pages_are_gone_through_with_the_pointer_and_the_arrows(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_made(Kept::default());
    app.sets_up(Page::General);
    assert!(app.sees("instructions text") && app.sees("project name"));
    let pages = [
        ("page Memory", "No notes yet."),
        ("page Tools and skills", "No tools or skills yet."),
        ("page Folders", "threads-work-in"),
        ("page Allowed", "Threads ask before they act."),
    ];
    for (page, shows) in pages {
        app.clicks(page);
        app.settles();
        assert!(app.sees(shows), "{page}");
        assert!(!app.sees("instructions text"), "{page}");
    }
    // Past the last there is nothing.
    app.keys("down");
    assert!(app.sees("Threads ask before they act."));
    for (_, shows) in pages.into_iter().rev().skip(1) {
        app.keys("up");
        assert!(app.sees(shows), "{shows}");
    }
    app.keys("up up");
    assert!(app.sees("instructions text"));
    app.keys("tab enter");
    assert!(app.sees("No notes yet."));
    app.keys("up");
    app.keys("escape");
    assert!(!app.is_set_up());
}

#[gpui::test]
fn a_projects_name_is_kept_by_return_or_by_going_on(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_made(Kept::default());
    app.sets_up(Page::General);
    built::sent();
    app.clicks("project name");
    app.keys("secondary-a");
    app.types("Yard");
    app.keys("enter");
    assert_eq!(names(&built::sent()), ["Yard"]);
    app.becomes(|projects| projects[0].name = "Yard".into());
    // Escape puts it back first, and closes only then.
    app.clicks("project name");
    app.keys("secondary-a");
    app.types("Attic");
    app.keys("escape");
    assert!(app.is_set_up());
    app.keys("enter");
    assert!(names(&built::sent()).is_empty());
    // Going on to something else keeps it.
    app.clicks("project name");
    app.keys("secondary-a");
    app.types("Cellar");
    app.clicks("page Memory");
    app.settles();
    assert_eq!(names(&built::sent()), ["Cellar"]);
    app.becomes(|projects| projects[0].name = "Cellar".into());
    // It always has one.
    app.clicks("page General");
    app.settles();
    app.clicks("project name");
    app.keys("secondary-a backspace enter");
    assert!(names(&built::sent()).is_empty());
    // Closing with the pointer keeps it too.
    app.keys("secondary-a");
    app.types("Loft");
    app.clicks("close project settings");
    app.settles();
    assert_eq!(names(&built::sent()), ["Loft"]);
    assert!(!app.is_set_up());
}

/// A name comes from elsewhere while the card is open.
#[gpui::test]
fn a_name_that_is_typed_isnt_written_over(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_made(Kept::default());
    app.sets_up(Page::General);
    app.becomes(|projects| projects[0].name = "Yard".into());
    built::sent();
    app.clicks("project name");
    app.keys("enter");
    assert!(names(&built::sent()).is_empty(), "the field took it over");
    app.keys("end");
    app.types(" two");
    app.becomes(|projects| projects[0].name = "Attic".into());
    app.keys("enter");
    assert_eq!(names(&built::sent()), ["Yard two"]);
}

/// The engine doesn't take it, or isn't there: it stays in the field, and Return tries again.
#[gpui::test]
fn a_name_that_wasnt_kept_is_there_still(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(Kept::default());
    app.sets_up(Page::General);
    built::sent();
    engine.borrow_mut().is_away = true;
    app.clicks("project name");
    app.keys("secondary-a");
    app.types("Yard");
    app.keys("enter");
    assert_eq!(names(&built::sent()), ["Yard"]);
    app.becomes(|_| {});
    app.keys("enter");
    assert_eq!(names(&built::sent()), ["Yard"]);
}

/// The ×, a press beside the card and Escape all ask the same.
#[gpui::test]
fn what_isnt_saved_is_thrown_away_the_second_time(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(Kept::default());
    for how in ["×", "beside", "escape"] {
        app.sets_up(Page::General);
        app.clicks("instructions text");
        app.types("Mine");
        app.clicks("page Folders");
        app.settles();
        let closes = |app: &mut Shown| match how {
            "escape" => app.keys("escape"),
            "beside" => app.presses_beside(),
            _ => {
                app.clicks("close project settings");
                app.settles();
            }
        };
        closes(&mut app);
        // It shows what it is about.
        assert!(app.is_set_up() && app.sees("why not") && app.sees("save instructions"));
        // More words are news, and told again.
        app.clicks("instructions text");
        app.types("!");
        assert!(!app.sees("why not"));
        closes(&mut app);
        assert!(app.is_set_up() && app.sees("why not"));
        closes(&mut app);
        assert!(!app.is_set_up());
        app.sets_up(Page::General);
        assert!(!app.sees("save instructions"), "they are gone");
        app.keys("escape");
    }
    assert_eq!(engine.borrow().context.instructions, "");
}

#[gpui::test]
fn command_return_saves_the_instructions(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(Kept::default());
    app.sets_up(Page::General);
    app.clicks("instructions text");
    app.types("One");
    app.keys("enter");
    assert_eq!(engine.borrow().context.instructions, "");
    app.types("two");
    app.keys("secondary-enter");
    assert_eq!(engine.borrow().context.instructions, "One\ntwo");
    assert!(app.is_set_up() && !app.sees("save instructions"));
}

#[gpui::test]
fn a_note_is_opened_written_and_come_back_to(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(notes(&["Soil", "Water"]));
    app.sets_up(Page::Memory);
    app.clicks("memory Soil");
    app.settles();
    assert!(app.sees("what a note says") && !app.sees("memory Water"));
    app.clicks("what a note says");
    app.types("Wet. ");
    // Not saved, it is told as instructions are.
    app.clicks("page Folders");
    app.settles();
    app.clicks("close project settings");
    app.settles();
    assert!(app.is_set_up() && app.sees("what a note says"));
    app.clicks("save note");
    app.settles();
    let has = |file: &str, words: &str| {
        let engine = engine.borrow();
        let mut notes = engine.notes.iter();
        notes.any(|(name, text)| name == file && text.contains(words))
    };
    assert!(has("Soil.md", "Wet."));
    // Saved, it is one of the list again.
    assert!(app.sees("memory Soil") && app.sees("memory Water"));
    app.clicks("new-note");
    app.settles();
    assert!(app.sees("what a note says"));
    // Escape goes to the list, then closes the card.
    app.keys("escape");
    assert!(app.sees("memory Soil"));
    app.keys("escape");
    assert!(!app.is_set_up(), "nothing was written in it");
}

#[gpui::test]
fn each_unsaved_note_is_told(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_made(notes(&["Soil", "Water"]));
    app.sets_up(Page::Memory);
    for note in ["memory Soil", "memory Water"] {
        app.clicks(note);
        app.settles();
        app.clicks("what a note says");
        app.types("Wet. ");
        app.clicks("leave note");
        app.settles();
    }
    for _ in ["Soil", "Water"] {
        app.clicks("close project settings");
        app.settles();
        assert!(app.is_set_up() && app.sees("what a note says"));
    }
    app.clicks("close project settings");
    app.settles();
    assert!(!app.is_set_up(), "both were told");

    // Escape goes to the list, tells it, and does as it said.
    app.sets_up(Page::Memory);
    app.clicks("memory Soil");
    app.settles();
    app.clicks("what a note says");
    app.types("Wet. ");
    app.keys("escape");
    assert!(app.sees("memory Soil"));
    app.keys("escape");
    assert!(app.sees("what a note says"));
    app.keys("escape");
    assert!(!app.is_set_up());
}

#[gpui::test]
fn a_note_is_written_and_opened_with_the_keys(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(notes(&["Soil", "Water"]));
    app.sets_up(Page::Memory);
    app.clicks("new-note");
    app.settles();
    app.types("Beds");
    app.keys("secondary-enter");
    let has = |name: &str| {
        let engine = engine.borrow();
        engine.notes.iter().any(|(file, _)| file.contains(name))
    };
    assert!(has("Beds") && !app.sees("what a note says"));
    // The keys are still in the card, though what had them is gone.
    app.keys("up");
    assert!(app.sees("instructions text"));
    app.keys("escape");
    assert!(!app.is_set_up());
    app.sets_up(Page::Memory);
    app.keys(TO_THE_FIRST_NOTE);
    // Its words come a while after its row went, and have the keys then.
    app.keys("down");
    built::is_on_its_way();
    app.keys("enter");
    built::but_no_more();
    assert!(!app.sees("memory Soil") && !app.sees("what a note says"));
    built::arrives();
    app.settles();
    assert!(app.sees("what a note says"));
    app.types("Dry. ");
    app.keys("secondary-enter");
    let is_written = (engine.borrow().notes.iter()).any(|(_, text)| text.contains("Dry. "));
    assert!(is_written && !app.sees("what a note says"));
    app.keys("escape");
    app.sets_up(Page::Memory);
    app.keys(TO_THE_FIRST_NOTE);
    app.keys("backspace");
    assert!(!has("Soil") && has("Water"));
}

/// An agent may save or delete one while the page is open.
#[gpui::test]
fn the_page_follows_what_agents_do_to_the_notes(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(notes(&["Soil", "Water"]));
    app.sets_up(Page::Memory);
    app.clicks("memory Soil");
    app.settles();
    app.clicks("what a note says");
    app.types("Wet. ");
    app.clicks("leave note");
    engine.borrow_mut().notes.remove(0);
    app.has_noted();
    app.settles();
    assert!(!app.sees("memory Soil") && app.sees("memory Water"));
    // What was written in it can still be saved.
    app.clicks("go-on-with-note");
    app.settles();
    app.clicks("save note");
    app.has_noted();
    app.settles();
    let is_back = engine
        .borrow()
        .notes
        .iter()
        .any(|(_, text)| text.contains("Wet."));
    assert!(is_back && app.sees("memory Soil"));
}

#[gpui::test]
fn a_deleted_note_can_be_put_back_until_all_is_forgotten(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(notes(&["Soil", "Water"]));
    app.sets_up(Page::Memory);
    app.hovers("memory Soil");
    app.clicks("forget Soil");
    app.settles();
    assert!(!app.sees("memory Soil") && app.sees("memory Water"));
    assert!(!app.sees("what a note says"), "it didn't open");
    app.clicks("deleted-notes");
    app.clicks("put back");
    app.settles();
    assert!(app.sees("memory Soil"));
    app.clicks("forget-everything");
    app.clicks("say no");
    // The question isn't there still when the person comes back.
    app.clicks("forget-everything");
    app.clicks("page General");
    app.clicks("page Memory");
    app.settles();
    assert!(!app.sees("say yes"));
    assert_eq!(engine.borrow().notes.len(), 2);
    app.clicks("forget-everything");
    app.clicks("say yes");
    assert_eq!(engine.borrow().notes.len(), 2, "nobody read that yet");
    app.settles();
    app.clicks("say yes");
    app.settles();
    let is_forgotten = engine.borrow().notes.is_empty() && engine.borrow().gone.is_empty();
    assert!(is_forgotten && app.sees("No notes yet."));
    assert!(!app.sees("forget-everything"), "there is nothing to forget");
}

#[gpui::test]
fn a_project_is_muted_and_heard_again(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_made(Kept::default());
    app.sets_up(Page::General);
    for is_muted in [true, false] {
        built::sent();
        app.clicks("notifications");
        let asked = built::sent();
        let mut mutes = asked.iter().filter_map(|request| match request {
            Request::MuteProject { is_muted, .. } => Some(*is_muted),
            _ => None,
        });
        assert_eq!(mutes.next(), Some(is_muted));
        app.becomes(|projects| projects[0].is_muted = is_muted);
        let project = ProjectId("p".into());
        let is = (app.store).read_with(app.cx, |store, _| store.is_muted(&project));
        assert_eq!(is, is_muted);
        // Its coordinator needs the person, who works elsewhere.
        let seen = app.is_left();
        for reason in [None, Some("Sign in")] {
            let coordinator = ThreadId::from(COORDINATOR);
            let store = app.store.read_with(app.cx, |store, _| {
                store.workspace.thread(&coordinator).cloned()
            });
            let mut thread = store.unwrap();
            thread.handover = reason.map(str::to_owned);
            app.hears_that(loft_protocol::Event::ThreadUpdated { thread });
        }
        assert_eq!(seen.borrow().is_empty(), is_muted);
        app.cx.update(|window, _| window.activate_window());
    }
}

#[gpui::test]
fn what_isnt_saved_is_one_projects_alone(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_made(Kept::default());
    app.becomes(|projects| {
        let mut other = projects[0].clone();
        other.id = ProjectId("q".into());
        projects.push(other);
    });
    app.sets_up(Page::General);
    app.clicks("instructions text");
    app.types("Mine");
    app.sets_up_that("q", Page::General);
    assert!(app.sees("instructions text") && !app.sees("save instructions"));
    app.sets_up(Page::General);
    assert!(app.sees("save instructions"));
}

/// From the sidebar, and from the list in the app's own settings.
#[gpui::test]
fn the_card_comes_from_elsewhere_too(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_made(Kept::default());
    let store = app.store.clone();
    app.cx.update(|window, cx| {
        window.activate_window();
        crate::settings::open_project(store, ProjectId("p".into()), cx);
    });
    app.settles();
    assert!(app.is_set_up());
    app.keys("escape");
    app.settings(crate::settings::Section::Projects);
    app.settles();
    app.clicks("set up Garden");
    app.settles();
    assert!(app.is_set_up() && app.sees("instructions text"));
}

/// It asks as every delete does, in the workspace, where the line with Undo comes too.
#[gpui::test]
fn a_project_is_deleted_like_everything_else(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_made(Kept::default());
    app.sets_up(Page::General);
    app.is_known();
    built::sent();
    app.clicks("delete-project");
    app.settles();
    assert!(!app.is_set_up());
    let asked = built::sent();
    let project_id = ProjectId("p".into());
    let looks = Doomed::Project { project_id };
    let is_it =
        |request: &Request| matches!(request, Request::LookAtDelete { what } if *what == looks);
    assert!(asked.iter().any(is_it), "{asked:?}");
    // One that goes elsewhere takes its card with it.
    app.sets_up(Page::General);
    app.becomes(Vec::clear);
    assert!(!app.is_set_up(), "it goes with its project");
}

#[gpui::test]
fn where_a_projects_threads_work_is_picked(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_made(Kept::default());
    app.becomes(|projects| projects[0].defaults.agent = Some(HarnessId("codex".into())));
    app.sets_up(Page::Folders);
    let picked = app.picks_by_keys("threads-work-in", "down down down enter");
    assert_eq!(picked.worktree, Some(true));
    assert!(picked.agent.is_some(), "the rest stays");
    let picked = app.picks_by_keys("threads-work-in", "down enter");
    assert_eq!(picked.worktree, None);
}
