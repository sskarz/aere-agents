// Changed for Aere Agents: new here.
//! A project's settings, the card over its window.

use super::*;
use crate::items::built;
use crate::settings::project_card::{self, Page};
use crate::store::work_folders::FolderChange;
use loft_protocol::{Doomed, ProjectId};

/// From its page's name: past the other pages, New Note and the ×.
const TO_THE_FIRST_NOTE: &str = "tab tab tab tab tab tab";

impl Shown<'_> {
    fn presses_beside(&mut self) {
        let card = self.cx.debug_bounds("project settings").unwrap();
        let at = gpui::point(card.left() / 2., card.center().y);
        self.cx.simulate_click(at, gpui::Modifiers::default());
        self.settles();
    }

    fn is_the_apps(&mut self) {
        let store = self.store.downgrade();
        (self.cx).update(|window, cx| crate::windows::testing::is_open(window, store, cx));
    }

    /// The person goes to another app. What they are told of there.
    fn leaves_the_app(&mut self) -> crate::attention::testing::Seen {
        let seen = (self.cx).update(|_, cx| crate::attention::testing::on_paper(cx));
        self.is_the_apps();
        self.cx.deactivate_window();
        self.cx.run_until_parked();
        seen
    }

    /// It stands further down than the card is high.
    fn scrolls_to(&mut self, what: &'static str) {
        let card = self.cx.debug_bounds("project settings").unwrap();
        self.cx.simulate_event(gpui::ScrollEvent {
            position: gpui::point(card.right() - px(40.), card.center().y),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-2_000.))),
            ..Default::default()
        });
        self.settles();
        let at = self.cx.debug_bounds(what).unwrap();
        assert!(at.bottom() < card.bottom(), "{what} {at:?} {card:?}");
    }

    pub(super) fn is_set_up(&mut self) -> bool {
        self.sees("project settings")
    }

    pub(super) fn keys_and_waits(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        self.settles();
    }

    /// Someone, here or elsewhere, changed the project.
    pub(super) fn becomes(&mut self, change: impl FnOnce(&mut Vec<loft_protocol::Project>)) {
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
        ("page Folders", "No folders yet."),
        ("page Allowed", "Agents ask before they act."),
    ];
    for (page, shows) in pages {
        app.clicks(page);
        app.settles();
        assert!(app.sees(shows), "{page}");
        assert!(!app.sees("instructions text"), "{page}");
    }
    // Past the last there is nothing.
    app.keys_and_waits("down");
    assert!(app.sees("Agents ask before they act."));
    for (_, shows) in pages.into_iter().rev().skip(1) {
        app.keys_and_waits("up");
        assert!(app.sees(shows), "{shows}");
    }
    app.keys_and_waits("up up");
    assert!(app.sees("instructions text"));
    app.keys_and_waits("tab enter");
    assert!(app.sees("No notes yet."));
    app.keys_and_waits("up");
    app.keys_and_waits("escape");
    assert!(!app.is_set_up());
}

#[gpui::test]
fn a_projects_name_is_kept_by_return_or_by_going_on(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_made(Kept::default());
    app.sets_up(Page::General);
    built::sent();
    app.clicks("project name");
    app.keys_and_waits("secondary-a");
    app.types("Yard");
    app.keys_and_waits("enter");
    assert_eq!(names(&built::sent()), ["Yard"]);
    app.becomes(|projects| projects[0].name = "Yard".into());
    // Escape puts it back first, and closes only then.
    app.clicks("project name");
    app.keys_and_waits("secondary-a");
    app.types("Attic");
    app.keys_and_waits("escape");
    assert!(app.is_set_up());
    app.keys_and_waits("enter");
    assert!(names(&built::sent()).is_empty());
    // Going on to something else keeps it.
    app.clicks("project name");
    app.keys_and_waits("secondary-a");
    app.types("Cellar");
    app.clicks("page Memory");
    app.settles();
    assert_eq!(names(&built::sent()), ["Cellar"]);
    app.becomes(|projects| projects[0].name = "Cellar".into());
    // It always has one.
    app.clicks("page General");
    app.settles();
    app.clicks("project name");
    app.keys_and_waits("secondary-a backspace enter");
    assert!(names(&built::sent()).is_empty());
    // Closing with the pointer keeps it too.
    app.keys_and_waits("secondary-a");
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
    app.keys_and_waits("enter");
    assert!(names(&built::sent()).is_empty(), "the field took it over");
    app.keys_and_waits("end");
    app.types(" two");
    app.becomes(|projects| projects[0].name = "Attic".into());
    app.keys_and_waits("enter");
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
    app.keys_and_waits("secondary-a");
    app.types("Yard");
    app.keys_and_waits("enter");
    assert_eq!(names(&built::sent()), ["Yard"]);
    app.becomes(|_| {});
    app.keys_and_waits("enter");
    assert_eq!(names(&built::sent()), ["Yard"]);
}

/// The window's own close button asks the card nothing.
#[gpui::test]
fn a_name_that_is_typed_is_kept_as_the_window_goes(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_made(Kept::default());
    app.sets_up(Page::General);
    app.clicks("project name");
    app.keys_and_waits("secondary-a");
    app.types("Yard");
    built::sent();
    app.cx.update(|window, _| window.remove_window());
    app.cx.run_until_parked();
    assert_eq!(names(&built::sent()), ["Yard"]);
}

/// The window under the card asks as the card does.
#[gpui::test]
fn a_window_stays_for_what_isnt_saved_on_its_card(cx: &mut TestAppContext) {
    use crate::windows::close;
    let mut app = Shown::new(cx);
    app.has_made(Kept::default());
    app.cx.update(|window, cx| {
        window.on_window_should_close(cx, project_card::may_go);
    });
    app.sets_up(Page::General);
    app.cx.update(|window, cx| {
        assert!(project_card::may_go(window, cx), "nothing was written");
    });
    app.clicks("instructions text");
    app.types("Mine");
    app.clicks("page Folders");
    app.settles();
    // By the system's button.
    assert!(!app.cx.simulate_close());
    app.settles();
    assert!(app.sees("why not") && app.sees("save instructions"));
    // More words are news, and told again: by our own button, and as the app ends.
    app.clicks("instructions text");
    app.types("!");
    app.cx.update(close);
    app.settles();
    assert!(app.is_set_up() && app.sees("why not"));
    app.clicks("instructions text");
    app.types("!");
    let may_all_go = |app: &mut Shown| app.cx.cx.update(project_card::may_all_go);
    assert!(!may_all_go(&mut app));
    app.settles();
    assert!(app.is_set_up() && app.sees("why not"));
    assert!(may_all_go(&mut app), "the person was told");

    // And by the key, which is still in the window's hands.
    app.clicks("instructions text");
    app.types("!");
    app.cx.dispatch_action(crate::workspace::Quit);
    app.settles();
    assert!(app.is_set_up() && app.sees("why not"));

    // What is thrown away with the card holds nothing.
    app.keys_and_waits("escape");
    assert!(!app.is_set_up());
    assert!(may_all_go(&mut app));
    app.cx.update(close);
    app.cx.run_until_parked();
    assert!(app.cx.cx.windows().is_empty());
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
            "escape" => app.keys_and_waits("escape"),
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
        app.keys_and_waits("escape");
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
    app.keys_and_waits("enter");
    assert_eq!(engine.borrow().context.instructions, "");
    app.types("two");
    app.keys_and_waits("secondary-enter");
    assert_eq!(engine.borrow().context.instructions, "One\ntwo");
    assert!(app.is_set_up() && !app.sees("save instructions"));
}

#[gpui::test]
fn a_notes_menu_is_the_same_in_the_settings(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(notes(&["Soil"]));
    app.sets_up(Page::Memory);
    let does = |app: &mut Shown, keys: &str| {
        app.clicks_right("memory Soil");
        app.keys_and_waits(keys);
    };
    // Nothing earlier, and no file to show: only its name is left.
    does(&mut app, "down down enter");
    assert!(app.sees("name field"));
    app.types("Good");
    app.keys_and_waits("space");
    app.types("Earth");
    app.keys_and_waits("enter");
    assert_eq!(engine.borrow().notes[0].0, "Good Earth.md");
    assert!(app.is_set_up(), "Return is the name's alone");
    assert!(app.sees("memory Good Earth"));

    // One with words that aren't saved opens instead.
    app.clicks("memory Good Earth");
    app.settles();
    app.clicks("edit note");
    app.clicks("what a note says");
    app.types("Wet. ");
    app.clicks("leave note");
    app.settles();
    assert!(app.sees("memory Good Earth"));
    app.clicks_right("memory Good Earth");
    app.keys_and_waits("down down enter");
    assert!(!app.sees("name field") && app.sees("what a note says"));
}

/// Without a mouse: F2 names the note, and the key for a menu opens it.
#[gpui::test]
fn a_note_s_menu_opens_by_a_key(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_made(notes(&["Soil"]));
    app.sets_up(Page::Memory);
    let mut tabs = 0;
    while !app.sees("name field") {
        tabs += 1;
        assert!(tabs < 40, "the note is never reached");
        app.keys_and_waits("tab");
        app.keys_and_waits("f2");
    }
    app.keys_and_waits("escape");
    assert!(app.is_set_up() && !app.sees("name field"));
    app.closes_everything();
    app.sets_up(Page::Memory);
    (0..tabs).for_each(|_| app.keys_and_waits("tab"));
    app.keys_and_waits("shift-f10");
    app.keys_and_waits("down down enter");
    assert!(app.sees("name field"));
}

#[gpui::test]
fn a_note_is_opened_written_and_come_back_to(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(notes(&["Soil", "Water"]));
    app.sets_up(Page::Memory);
    app.clicks("memory Soil");
    app.settles();
    assert!(app.sees("note markdown") && app.sees("what a note says") && !app.sees("memory Water"));
    app.clicks("edit note");
    app.settles();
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
    app.keys_and_waits("escape");
    assert!(app.sees("memory Soil"));
    app.keys_and_waits("escape");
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
        app.clicks("edit note");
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
    app.clicks("edit note");
    app.clicks("what a note says");
    app.types("Wet. ");
    app.keys_and_waits("escape");
    assert!(app.sees("memory Soil"));
    app.keys_and_waits("escape");
    assert!(app.sees("what a note says"));
    app.keys_and_waits("escape");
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
    app.keys_and_waits("secondary-enter");
    let has = |name: &str| {
        let engine = engine.borrow();
        engine.notes.iter().any(|(file, _)| file.contains(name))
    };
    assert!(has("Beds") && !app.sees("what a note says"));
    // The keys are still in the card, though what had them is gone.
    app.keys_and_waits("up");
    assert!(app.sees("instructions text"));
    app.keys_and_waits("escape");
    assert!(!app.is_set_up());
    app.sets_up(Page::Memory);
    app.keys_and_waits(TO_THE_FIRST_NOTE);
    // Its words come a while after its row went, and have the keys then.
    app.keys_and_waits("down");
    built::is_on_its_way();
    app.keys_and_waits("space");
    built::but_no_more();
    assert!(!app.sees("memory Soil") && !app.sees("what a note says"));
    built::arrives();
    app.settles();
    assert!(app.sees("note markdown") && app.sees("what a note says"));
    app.clicks("edit note");
    app.settles();
    app.types("Dry. ");
    app.keys_and_waits("secondary-enter");
    let is_written = (engine.borrow().notes.iter()).any(|(_, text)| text.contains("Dry. "));
    assert!(is_written && !app.sees("what a note says"));
    app.keys_and_waits("escape");
    app.sets_up(Page::Memory);
    app.keys_and_waits(TO_THE_FIRST_NOTE);
    app.keys_and_waits("backspace");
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
    app.clicks("edit note");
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
    app.clicks("undo delete note");
    assert!(app.is_set_up(), "the card stays");
    assert_eq!(engine.borrow().notes.len(), 2);
    app.has_noted();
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
fn a_memory_note_renders_markdown_in_view_mode_and_strips_marks_in_list_rows(
    cx: &mut TestAppContext,
) {
    let mut app = Shown::new(cx);
    let mut kept = notes(&["**Open** `work`"]);
    kept.notes[0].1 =
        "1. **Mac Beta 62 (`v1.0.0-beta.62`)** — [docs](https://example.com/a(b))\n```sh\nls *foo*\n```"
            .into();
    app.has_made(kept);
    app.sets_up(Page::Memory);
    assert!(app.sees("memory Open work"));
    assert!(app.sees("memory summary Mac Beta 62 (v1.0.0-beta.62) — docs ls *foo*"));
    app.clicks("memory Open work");
    app.settles();
    assert!(app.sees("note markdown") && app.sees("edit note") && !app.sees("save note"));
    assert!(app.sees("note body Mac Beta 62 (v1.0.0-beta.62) — docs ls *foo*"));
    app.clicks("edit note");
    app.settles();
    assert!(!app.sees("note markdown") && app.sees("save note") && app.sees("cancel note"));
    app.types("Draft ");
    app.clicks("cancel note");
    app.settles();
    assert!(app.sees("note markdown") && !app.sees("save note"));
}

#[gpui::test]
fn cancelling_a_note_after_a_concurrent_update_reloads_the_newer_version(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(notes(&["Soil"]));
    app.sets_up(Page::Memory);
    app.clicks("memory Soil");
    app.settles();
    assert!(app.sees("note body About Soil"));
    app.clicks("edit note");
    app.settles();
    app.types("Draft ");
    // Another agent updates the note while the user is editing.
    engine.borrow_mut().notes[0].1 = "**Updated** by agent".into();
    engine.borrow_mut().saves += 1;
    app.has_noted();
    app.settles();
    assert!(app.sees("take theirs"));
    // Cancelling discards the draft and reloads the newer saved version.
    app.clicks("cancel note");
    app.settles();
    assert!(app.sees("note markdown") && !app.sees("take theirs") && !app.sees("save note"));
    assert!(app.sees("note body Updated by agent"));
}

#[gpui::test]
fn cancelling_a_note_keeps_conflict_actionable_when_reload_fails(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(notes(&["Soil"]));
    app.sets_up(Page::Memory);
    app.clicks("memory Soil");
    app.settles();
    app.clicks("edit note");
    app.settles();
    app.types("Draft ");
    engine.borrow_mut().notes[0].1 = "**Updated** by agent".into();
    engine.borrow_mut().saves += 1;
    app.has_noted();
    app.settles();
    assert!(app.sees("take theirs"));
    // If reloading the newer note fails on Cancel, keep "Show the New One" actionable.
    engine.borrow_mut().is_away = true;
    app.clicks("cancel note");
    app.settles();
    assert!(
        app.sees("note markdown") && app.sees("take theirs") && app.sees("note body About Soil")
    );
    // Once the engine is back, clicking "Show the New One" loads the newer version.
    engine.borrow_mut().is_away = false;
    app.clicks("take theirs");
    app.settles();
    assert!(!app.sees("take theirs") && app.sees("note body Updated by agent"));
}

/// What the chats outside projects remember is on the AI Agents page.
#[gpui::test]
fn the_notes_of_the_chats_unfold_in_settings(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(notes(&["Soil", "Water"]));
    let chats = app.store.read_with(app.cx, |store, _| {
        store.daemon_paths().chats_dir().display().to_string()
    });
    app.becomes(|projects| projects[0].root_path = chats);
    let view = app.settings(crate::settings::Section::Agents);
    app.cx
        .simulate_resize(gpui::size(gpui::px(1000.), gpui::px(1800.)));
    app.settles();
    assert!(app.sees("agents-notes") && !app.sees("memory Soil"));
    app.clicks("agents-notes");
    app.settles();
    assert!(app.sees("memory Soil") && app.sees("memory Water"));

    app.hovers("memory Soil");
    app.clicks("forget Soil");
    app.settles();
    assert_eq!(engine.borrow().notes.len(), 1);
    app.clicks("undo delete note");
    app.has_noted();
    app.settles();
    assert!(app.sees("memory Soil"));

    // What is begun outlives the page, and the window says so before it closes.
    app.clicks("new-chat-note");
    app.settles();
    app.types("Beds");
    app.clicks("settings section General");
    let may_go = |app: &mut Shown| {
        app.cx
            .update(|window, cx| view.update(cx, |view, cx| view.may_go(window, cx)))
    };
    assert!(!may_go(&mut app));
    app.settles();
    assert!(app.sees("what a note says"));
    assert!(may_go(&mut app), "they were told");
    app.clicks("cancel note");
    app.settles();
    assert!(app.sees("memory Water") && engine.borrow().notes.len() == 2);

    app.clicks("forget-everything");
    app.settles();
    app.clicks("say yes");
    app.settles();
    assert!(engine.borrow().notes.is_empty() && app.sees("Nothing yet."));
    app.clicks("agents-notes");
    app.settles();
    assert!(!app.sees("Nothing yet."));
}

/// It is written down again only once the person knows.
#[gpui::test]
fn a_note_that_was_deleted_meanwhile_is_saved_again_after_a_word(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(notes(&["Soil"]));
    app.sets_up(Page::Memory);
    app.clicks("memory Soil");
    app.settles();
    app.clicks("edit note");
    app.clicks("what a note says");
    app.types("Wet. ");
    engine.borrow_mut().notes.clear();
    app.has_noted();
    app.settles();
    app.clicks("save note");
    app.settles();
    assert!(engine.borrow().notes.is_empty() && app.sees("what a note says"));
    app.clicks("save note");
    app.settles();
    let notes = engine.borrow().notes.clone();
    assert!(
        notes.len() == 1 && notes[0].1.contains("Wet. "),
        "{notes:?}"
    );
}

#[gpui::test]
fn a_project_is_muted_and_heard_again(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_made(Kept::default());
    app.sets_up(Page::General);
    app.scrolls_to("notifications");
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
        let seen = app.leaves_the_app();
        for needs in [false, true] {
            let coordinator = ThreadId(COORDINATOR.into());
            let store = app.store.read_with(app.cx, |store, _| {
                store.workspace.thread(&coordinator).cloned()
            });
            let mut thread = store.unwrap();
            thread.waits_for_person = needs;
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
    app.keys_and_waits("escape");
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
    app.is_the_apps();
    app.scrolls_to("delete-project");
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

fn has_folders(paths: &[&str]) -> Kept {
    super::given_tests::given("", paths, &[])
}

#[gpui::test]
fn how_threads_work_in_a_folder_is_picked_for_each(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(has_folders(&["/w/Site", "/w/Notes", "/w/Site two"]));
    app.sets_up(Page::Folders);
    // (Without saved versions there is nothing to pick.)
    assert!(app.sees("work in Site") && !app.sees("work in Notes"));
    let copies = || -> Vec<bool> {
        let engine = engine.borrow();
        engine.folders.iter().map(|f| f.own_copy).collect()
    };
    assert_eq!(copies(), [true, false, true]);
    app.clicks("work in Site");
    app.keys_and_waits("down down enter");
    assert_eq!(copies(), [false, false, true]);
    app.clicks("work in Site");
    app.keys_and_waits("down enter");
    assert_eq!(copies(), [true, false, true]);
}

/// The page looks at each: one that became a repository since can be worked in by copies.
#[gpui::test]
fn a_folder_that_became_a_repository_can_have_copies(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(has_folders(&["/w/Site"]));
    let was = |engine: &mut Kept| {
        let folder = &mut engine.folders[0];
        (folder.is_git, folder.own_copy) = (false, false);
        folder.clone()
    };
    let was = was(&mut engine.borrow_mut());
    app.becomes(|projects| projects[0].folders = vec![was]);
    engine.borrow_mut().folders[0].is_git = true;
    app.sets_up(Page::Folders);
    app.settles();
    app.clicks("work in Site");
    app.keys_and_waits("down enter");
    assert!(engine.borrow().folders[0].own_copy);
}

/// Each is made on top of the one before, whatever the engine said by then.
#[gpui::test]
fn two_changes_to_the_folders_at_once_are_both_kept(cx: &mut TestAppContext) {
    two_changes_at_once(cx, true);
}

#[gpui::test]
fn a_change_nobody_told_this_window_of_is_kept(cx: &mut TestAppContext) {
    two_changes_at_once(cx, false);
}

fn two_changes_at_once(cx: &mut TestAppContext, is_told: bool) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(has_folders(&["/w/Site", "/w/Notes", "/w/Site two"]));
    app.sets_up(Page::Folders);
    built::is_on_its_way();
    app.clicks("options Notes");
    app.keys_and_waits("up enter");
    // Another window gives it one in between.
    (engine.borrow_mut().folders).push(super::given_tests::folder("/w/House"));
    let folders = engine.borrow().folders.clone();
    if is_told {
        app.store.update(app.cx, |store, cx| {
            store.workspace.projects[0].folders = folders;
            cx.notify();
        });
    }
    app.clicks("options Site two");
    app.keys_and_waits("up enter");
    built::arrives();
    app.settles();
    let paths: Vec<_> = (engine.borrow().folders.iter())
        .map(|f| f.path.clone())
        .collect();
    assert_eq!(paths, ["/w/Site", "/w/House"]);
    assert!(app.sees("work folder Site") && app.sees("work folder House"));
    assert!(!app.sees("work folder Notes"));
    assert!(!app.sees("work folder Site two"));
}

/// One that is refused doesn't hold up, or take along, the one behind it.
#[gpui::test]
fn a_change_behind_a_refused_one_is_made(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(has_folders(&["/w/Site", "/w/Notes"]));
    app.sets_up(Page::Folders);
    built::is_on_its_way();
    let project = loft_protocol::ProjectId("p".into());
    let said = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    app.store.update(app.cx, |store, cx| {
        let path = |path: &str| path.to_owned();
        let add = FolderChange::Add {
            path: path("/away/Attic"),
        };
        let remove = FolderChange::Remove {
            path: path("/w/Notes"),
        };
        for change in [add, remove] {
            let said = said.clone();
            store.change_folder(project.clone(), change, cx, move |_, why, _| {
                said.borrow_mut().push(why.is_some());
            });
        }
    });
    built::arrives();
    app.settles();
    assert_eq!(*said.borrow(), [true, false]);
    assert_eq!(engine.borrow().folders.len(), 1);
    assert!(app.sees("work folder Site") && !app.sees("work folder Notes"));
}

#[gpui::test]
fn a_folder_that_moved_is_located(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(has_folders(&["/away/Site", "/w/Notes"]));
    app.store
        .update(app.cx, |store, _| store.remote = Some("box".into()));
    app.sets_up(Page::Folders);
    assert!(app.sees("locate Site") && !app.sees("locate Notes"));
    // (How its threads work in it isn't asked while it isn't there.)
    assert!(!app.sees("work in Site"));
    app.clicks("locate Site");
    app.settles();
    app.types("/w/Site");
    app.keys_and_waits("enter");
    let first = engine.borrow().folders[0].clone();
    assert_eq!((&*first.path, first.own_copy), ("/w/Site", true));
    assert!(app.is_set_up());
    assert!(!app.sees("locate Site") && app.sees("work in Site"));
    // It was asked once: nothing else is over the card.
    app.keys_and_waits("escape");
    assert!(!app.is_set_up());
}

#[gpui::test]
fn a_folder_that_cant_be_added_says_why(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(has_folders(&["/w/Notes"]));
    app.store
        .update(app.cx, |store, _| store.remote = Some("box".into()));
    app.sets_up(Page::Folders);
    for (path, count) in [("/away/Attic", 1), ("/w/Site", 2)] {
        app.clicks("add-folder");
        app.settles();
        app.types(path);
        app.keys_and_waits("enter");
        assert_eq!(engine.borrow().folders.len(), count);
        assert!(app.is_set_up());
        assert_eq!(app.sees("why not"), count == 1);
    }
    assert!(app.sees("work folder Site"));
}

#[gpui::test]
fn a_project_is_put_away_and_brought_back(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_made(super::given_tests::given("One", &["/w/Site"], &["Letters"]));
    app.sets_up(Page::General);
    for is_away in [true, false] {
        built::sent();
        app.scrolls_to("archive-project");
        app.clicks("archive-project");
        app.settles();
        let asked = built::sent();
        let mut asked = asked.iter().filter_map(|request| match request {
            Request::ArchiveProject { archived, .. } => Some(*archived),
            _ => None,
        });
        assert_eq!(asked.next(), Some(is_away));
        app.becomes(|projects| projects[0].is_archived = is_away);
        assert!(app.is_set_up());
        // Put away it can be read, and nothing is added to it.
        for (page, adds) in [
            ("page Folders", "add-folder"),
            ("page Tools and skills", "marketplace"),
            ("page Tools and skills", "turn Letters"),
            ("page Memory", "new-note"),
            ("page General", "project icon"),
        ] {
            app.clicks(page);
            app.settles();
            assert_eq!(app.sees(adds), !is_away, "{adds}");
        }
        app.clicks("instructions text");
        app.types("Mine");
        assert_eq!(app.sees("save instructions"), !is_away);
    }
}

#[gpui::test]
fn an_icon_is_picked_on_the_card(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_made(Kept::default());
    app.sets_up(Page::General);
    app.clicks("project icon");
    app.settles();
    built::sent();
    let picks = |app: &mut Shown, what: &'static str| {
        app.clicks(what);
        let sent = built::sent();
        let stamp = sent.iter().find_map(|request| match request {
            Request::EditProject {
                icon: Some(loft_protocol::NewIcon::Stamp { stamp }),
                name: None,
                folders: None,
                ..
            } => Some(*stamp),
            _ => None,
        });
        let stamp = stamp.unwrap();
        app.settles();
        (stamp.shape.label(), stamp.ink.label())
    };
    let (_, ink) = picks(&mut app, "pick Moss");
    assert_eq!(ink, "Moss");
    // It is still open, and goes on from there before the engine said so.
    assert_eq!(picks(&mut app, "pick Leaf"), ("Leaf", "Moss"));
    app.keys_and_waits("escape");
    assert!(app.is_set_up() && !app.sees("pick Leaf"));
}
