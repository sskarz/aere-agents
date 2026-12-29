// Changed for Aere Agents: new here.
//! A project's settings, the card over its window.

use super::*;
use crate::items::built;
use crate::settings::project_card::Page;
use loft_protocol::ProjectId;

impl Shown<'_> {
    fn is_set_up(&mut self) -> bool {
        self.sees("project settings")
    }

    fn keys(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        self.plays(1_000);
    }

    /// Someone, here or elsewhere, changed the project.
    fn becomes(&mut self, change: impl FnOnce(&mut Vec<loft_protocol::Project>)) {
        self.store.update(self.cx, |store, cx| {
            change(&mut store.workspace.projects);
            cx.notify();
        });
        self.plays(1_000);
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
        app.plays(1_000);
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
    assert!(names(&built::sent()).is_empty());
    // Going on to something else keeps it.
    app.clicks("project name");
    app.keys("secondary-a");
    app.types("Cellar");
    app.clicks("page Memory");
    app.plays(1_000);
    assert_eq!(names(&built::sent()), ["Cellar"]);
    app.becomes(|projects| projects[0].name = "Cellar".into());
    // It always has one.
    app.clicks("page General");
    app.plays(1_000);
    app.clicks("project name");
    app.keys("secondary-a backspace enter");
    assert!(names(&built::sent()).is_empty());
    app.keys("escape");
    assert!(!app.is_set_up());
}

/// The ×, a press beside the card and Escape all ask the same.
#[gpui::test]
fn what_isnt_saved_is_thrown_away_the_second_time(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(Kept::default());
    for is_key in [false, true] {
        app.sets_up(Page::General);
        app.clicks("instructions text");
        app.types("Mine");
        app.clicks("page Folders");
        app.plays(1_000);
        let closes = |app: &mut Shown| match is_key {
            true => app.keys("escape"),
            false => {
                app.clicks("close project settings");
                app.plays(1_000);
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
    app.plays(1_000);
    assert!(app.sees("what a note says") && !app.sees("memory Water"));
    app.clicks("what a note says");
    app.types("Wet. ");
    // Not saved, it is told as instructions are.
    app.clicks("page Folders");
    app.plays(1_000);
    app.clicks("close project settings");
    app.plays(1_000);
    assert!(app.is_set_up() && app.sees("what a note says"));
    app.clicks("save note");
    app.plays(1_000);
    let has = |file: &str, words: &str| {
        let engine = engine.borrow();
        let mut notes = engine.notes.iter();
        notes.any(|(name, text)| name == file && text.contains(words))
    };
    assert!(has("Soil.md", "Wet."));
    // Saved, it is one of the list again.
    assert!(app.sees("memory Soil") && app.sees("memory Water"));
    app.clicks("new-note");
    app.plays(1_000);
    assert!(app.sees("what a note says"));
    app.keys("escape");
    assert!(!app.is_set_up(), "nothing was written in it");
}

#[gpui::test]
fn a_deleted_note_can_be_put_back_until_all_is_forgotten(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(notes(&["Soil", "Water"]));
    app.sets_up(Page::Memory);
    app.hovers("memory Soil");
    app.clicks("forget Soil");
    app.plays(1_000);
    assert!(!app.sees("memory Soil") && app.sees("memory Water"));
    assert!(!app.sees("what a note says"), "it didn't open");
    app.clicks("deleted-notes");
    app.clicks("put back");
    app.plays(1_000);
    assert!(app.sees("memory Soil"));
    app.clicks("forget-everything");
    app.clicks("say no");
    assert_eq!(engine.borrow().notes.len(), 2);
    app.clicks("forget-everything");
    app.clicks("say yes");
    assert_eq!(engine.borrow().notes.len(), 2, "nobody read that yet");
    app.plays(1_000);
    app.clicks("say yes");
    app.plays(1_000);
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
    }
}

#[gpui::test]
fn a_project_is_deleted_only_after_a_yes(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_made(Kept::default());
    app.sets_up(Page::General);
    let card = app.cx.debug_bounds("project settings").unwrap();
    let deletes = || {
        let asked = built::sent();
        let mut asked = asked.iter();
        asked.any(|request| matches!(request, Request::RemoveProject { .. }))
    };
    app.clicks("delete-project");
    // It scrolls, and doesn't grow.
    assert_eq!(app.cx.debug_bounds("project settings"), Some(card));
    app.clicks("say no");
    // The question isn't there still when the person comes back.
    app.clicks("delete-project");
    app.clicks("page Memory");
    app.clicks("page General");
    app.plays(1_000);
    assert!(!app.sees("say yes") && !deletes());
    // Its yes stands where the button was: a double-click doesn't say it.
    app.clicks("delete-project");
    app.clicks("say yes");
    assert!(app.sees("say yes") && !deletes());
    app.plays(1_000);
    app.clicks("say yes");
    assert!(deletes());
    app.becomes(Vec::clear);
    assert!(!app.is_set_up(), "it goes with its project");
}

#[gpui::test]
fn where_a_projects_threads_work_is_picked(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_made(Kept::default());
    app.sets_up(Page::Folders);
    let picked = app.picks_by_keys("threads-work-in", "down down down enter");
    assert_eq!(picked.worktree, Some(true));
    let picked = app.picks_by_keys("threads-work-in", "down enter");
    assert_eq!(picked.worktree, None);
}
