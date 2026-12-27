// Changed for Aere Agents: new here.
//! What the person gives a project: in the Context tab, and where it is changed.

use super::*;
use crate::project::given::GivenView;
use loft_protocol::{ContextChange, Event, ProjectFolder, ProjectId};

fn skill(name: &str) -> ProjectSkill {
    ProjectSkill {
        id: name.to_lowercase(),
        name: name.into(),
        description: format!("About {name}"),
        is_on: true,
        problem: None,
        path: format!("/skills/{name}"),
    }
}

fn folder(path: &str, added_at_ms: i64) -> ProjectFolder {
    ProjectFolder {
        path: path.into(),
        added_at_ms,
        is_there: true,
    }
}

fn given(instructions: &str, folders: &[&str], skills: &[&str]) -> Kept {
    let folders = folders.iter().zip(1..).map(|(path, at)| folder(path, at));
    Kept {
        context: ProjectContext {
            instructions: instructions.into(),
            folders: folders.collect(),
            skills: skills.iter().map(|name| skill(name)).collect(),
        },
        ..Kept::default()
    }
}

impl Kept {
    pub(super) fn given(&self) -> Response {
        Response::ProjectContext {
            context: self.context.clone(),
        }
    }

    pub(super) fn changes(&mut self, change: &ContextChange) -> Result<(), ErrorBody> {
        if self.refuses {
            return Err(ErrorBody::new(ErrorCode::Conflict, "there is no room"));
        }
        let has = &mut self.context;
        match change {
            ContextChange::Instructions { text, over } => {
                if has.instructions != *over {
                    return Err(ErrorBody::new(ErrorCode::Conflict, "somebody else did"));
                }
                has.instructions = text.clone();
            }
            ContextChange::AddFolder { path } => has.folders.push(folder(path, 1_000)),
            ContextChange::RemoveFolder { path } => has.folders.retain(|f| f.path != *path),
            ContextChange::AddSkill { path } => has.skills.push(skill(path)),
            ContextChange::TurnSkill { id, is_on } => {
                has.skills.iter_mut().find(|s| s.id == *id).unwrap().is_on = *is_on;
            }
            ContextChange::RemoveSkill { id } => {
                let gone = has.skills.extract_if(.., |s| s.id == *id);
                self.skills_gone.extend(gone);
            }
            ContextChange::RestoreSkill { id } => {
                let back = self.skills_gone.extract_if(.., |s| s.id == *id);
                has.skills.extend(back);
            }
        }
        Ok(())
    }
}

impl Shown<'_> {
    /// Another window changed what the project is given.
    fn is_given(&mut self) {
        self.hears_that(Event::ProjectContextChanged {
            project_id: ProjectId("p".into()),
        });
    }

    /// The window shows the part of the project's settings that is about it.
    fn changes_what_is_given(&mut self) {
        // (What was there goes first, as a window that is closed does.)
        self.settings(crate::settings::Section::Appearance);
        let store = self.store.clone();
        self.cx.update(|window, cx| {
            let project = ProjectId("p".into());
            let view = cx.new(|cx| GivenView::new(store, project, window, cx));
            window.replace_root(cx, |window, cx| {
                gpui_kit::component::Root::new(view, window, cx)
            });
        });
        self.draws();
    }

    fn top_of(&mut self, name: &'static str) -> gpui::Pixels {
        let bounds = self.cx.debug_bounds(name);
        bounds.unwrap_or_else(|| panic!("no {name}")).top()
    }
}

#[gpui::test]
fn the_context_tab_has_all_of_it_in_its_order(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let mut kept = given("Be brief", &["/w/Alpha", "/w/Zulu"], &["Letters"]);
    kept.notes = notes(&["Middle"]).notes;
    app.has_made(kept);
    app.clicks("tab Context");
    app.draws();
    let order = [
        "instructions",
        "skill Letters",
        "folder Zulu",
        "folder Alpha",
        "note Middle",
    ];
    let mut tops = order.map(|name| app.top_of(name));
    // The one changed last is first, folder or note.
    assert!(tops.is_sorted(), "{tops:?}");
    app.clicks("by-name");
    app.leaves_the_list();
    tops = [
        "instructions",
        "skill Letters",
        "folder Alpha",
        "note Middle",
        "folder Zulu",
    ]
    .map(|name| app.top_of(name));
    assert!(tops.is_sorted(), "{tops:?}");
}

#[gpui::test]
fn the_context_tab_says_what_changed_elsewhere(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(given("", &[], &[]));
    app.clicks("tab Context");
    assert!(app.sees("instructions") && !app.sees("skill Letters"));
    engine.borrow_mut().context.skills.push(skill("Letters"));
    app.is_given();
    assert!(app.sees("skill Letters"));
}

#[gpui::test]
fn a_search_finds_in_all_of_it(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let mut kept = given("", &["/w/Garden", "/w/House"], &["Gardening", "Letters"]);
    kept.notes = notes(&["My garden", "Other"]).notes;
    app.has_made(kept);
    app.clicks("tab Context");
    app.clicks("search context");
    app.types("garden");
    let found = ["skill Gardening", "folder Garden", "note My garden"];
    let others = [
        "skill Letters",
        "folder House",
        "note Other",
        "instructions",
    ];
    for name in found {
        assert!(app.sees(name), "{name}");
    }
    for name in others {
        assert!(!app.sees(name), "{name}");
    }
    app.clicks("search context");
    for name in found.into_iter().chain(others) {
        assert!(app.sees(name), "{name}");
    }
}

#[gpui::test]
fn the_filter_shows_one_kind(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let mut kept = given("", &["/w/House"], &["Letters"]);
    kept.notes = notes(&["Other"]).notes;
    app.has_made(kept);
    app.clicks("tab Context");
    let kinds = ["skill Letters", "folder House", "note Other"];
    for (steps, shown) in [(2, 0), (3, 1), (4, 2)] {
        app.clicks("filter context");
        app.cx.simulate_keystrokes(&"down ".repeat(steps));
        app.cx.simulate_keystrokes("enter");
        app.draws();
        for (ix, kind) in kinds.into_iter().enumerate() {
            assert_eq!(app.sees(kind), ix == shown, "{kind}, {steps}");
        }
        assert!(!app.sees("instructions"));
    }
}

#[gpui::test]
fn a_folder_that_was_taken_out_can_be_had_back(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(given("", &["/w/Garden", "/w/House"], &[]));
    app.clicks("tab Context");
    app.hovers("folder House");
    app.clicks("remove folder House");
    assert_eq!(engine.borrow().context.folders.len(), 1);
    assert!(!app.sees("folder House"));
    // It is offered where it was.
    assert!(app.top_of("undo folder") < app.top_of("folder Garden"));
    // Not while the engine is away, but then it can be tried again.
    engine.borrow_mut().is_away = true;
    app.clicks("undo folder");
    engine.borrow_mut().is_away = false;
    app.clicks("undo folder");
    assert_eq!(engine.borrow().context.folders[1].path, "/w/House");
    assert!(app.sees("folder House") && !app.sees("undo folder"));
}

#[gpui::test]
fn a_folder_can_be_had_back_for_a_while_only(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_made(given("", &["/w/House"], &[]));
    app.clicks("tab Context");
    app.hovers("folder House");
    app.clicks("remove folder House");
    app.waits(9_000);
    app.draws();
    assert!(!app.sees("undo folder"));
}

#[gpui::test]
fn many_skills_build_only_the_lines_that_are_seen(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let names: Vec<String> = (0..2_000).map(|n| format!("S{n}")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    app.has_made(given("", &[], &names));
    app.clicks("tab Context");
    app.draws();
    assert!(app.sees("skill S0") && !app.sees("skill S1000"));
}

#[gpui::test]
fn instructions_are_saved_over_what_was_shown(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(given("Be brief", &[], &[]));
    app.changes_what_is_given();
    assert!(!app.sees("save instructions"));
    app.clicks("instructions text");
    app.types("!");
    asked(&engine);
    app.clicks("save instructions");
    let Some(Request::ChangeProjectContext { change, .. }) = asked(&engine).pop() else {
        panic!("they aren't saved");
    };
    let ContextChange::Instructions { text, over } = change else {
        panic!("{change:?}");
    };
    assert_eq!(over, "Be brief");
    assert!(text.contains('!') && text.len() == "Be brief!".len());
    assert!(!app.sees("save instructions"));
}

#[gpui::test]
fn what_somebody_else_wrote_is_never_written_over_unseen(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(given("One", &[], &[]));
    app.changes_what_is_given();
    let other = |app: &mut Shown, words: &str| {
        engine.borrow_mut().context.instructions = words.into();
        app.is_given();
    };
    // Nothing was written here: it follows.
    other(&mut app, "Two");
    assert!(!app.sees("save instructions") && !app.sees("keep my instructions"));
    app.clicks("instructions text");
    app.types("Mine");
    other(&mut app, "Three");
    assert!(!app.sees("save instructions"), "it isn't a plain save now");
    app.clicks("take their instructions");
    assert!(!app.sees("save instructions") && !app.sees("keep my instructions"));
    app.types("Mine");
    other(&mut app, "Four");
    app.clicks("keep my instructions");
    let words = engine.borrow().context.instructions.clone();
    assert!(words.contains("Mine") && words.contains("Three"), "{words}");
    assert!(!app.sees("save instructions") && !app.sees("keep my instructions"));
}

#[gpui::test]
fn what_couldnt_be_saved_stays_in_the_field(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(given("One", &[], &[]));
    app.changes_what_is_given();
    app.clicks("instructions text");
    app.types("Mine");
    for is_away in [false, true] {
        engine.borrow_mut().is_away = is_away;
        engine.borrow_mut().refuses = !is_away;
        app.clicks("save instructions");
        assert_eq!(engine.borrow().context.instructions, "One");
    }
    engine.borrow_mut().is_away = false;
    app.clicks("save instructions");
    assert!(engine.borrow().context.instructions.contains("Mine"));
}

#[gpui::test]
fn a_skill_is_turned_off_and_removed_and_had_back(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(given("", &["/w/House"], &["Letters", "Maths"]));
    app.changes_what_is_given();
    app.clicks("turn Letters");
    assert!(!engine.borrow().context.skills[0].is_on);
    app.clicks("remove Letters");
    assert_eq!(engine.borrow().context.skills.len(), 1);
    assert!(app.top_of("undo removal") < app.top_of("remove Maths"));
    app.clicks("undo removal");
    let has = |name: &str| {
        engine
            .borrow()
            .context
            .skills
            .iter()
            .any(|s| s.name == name)
    };
    assert!(has("Letters") && app.sees("remove Letters") && !app.sees("undo removal"));
    app.clicks("remove House");
    assert!(engine.borrow().context.folders.is_empty());
    app.clicks("undo removal");
    assert_eq!(engine.borrow().context.folders.len(), 1);
}

/// The settings are this computer's, and know nothing of that project.
#[gpui::test]
fn a_window_on_another_computer_changes_them_in_the_tab(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(given("One", &[], &["Letters"]));
    app.store
        .update(app.cx, |store, _| store.remote = Some("box".into()));
    app.clicks("tab Context");
    app.clicks("instructions");
    app.clicks("instructions text");
    app.types("Mine");
    // What was written is there when the person comes back to it.
    app.clicks("leave given");
    app.clicks("skill Letters");
    app.clicks("save instructions");
    assert!(engine.borrow().context.instructions.contains("Mine"));
    app.clicks("leave given");
    assert!(app.sees("instructions") && !app.sees("instructions text"));
}

#[gpui::test]
fn the_settings_keep_what_isnt_saved(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(given("One", &[], &[]));
    app.store.update(app.cx, |store, _| {
        let mut other = store.workspace.projects[0].clone();
        other.id = ProjectId("q".into());
        store.workspace.projects.push(other);
    });
    let settings = app.settings(crate::settings::Section::Projects);
    let opens = |app: &mut Shown, project: &str| {
        settings.update(app.cx, |settings, cx| {
            settings.open_project(ProjectId(project.into()));
            cx.notify();
        });
        app.plays(1_000);
    };
    opens(&mut app, "p");
    app.clicks("instructions text");
    app.types("Mine");
    opens(&mut app, "q");
    assert!(app.sees("instructions text") && !app.sees("save instructions"));
    opens(&mut app, "p");
    app.clicks("save instructions");
    assert!(engine.borrow().context.instructions.contains("Mine"));
}

/// The window with the settings was closed, say.
#[gpui::test]
fn what_isnt_saved_waits_and_goes_over_nothing_unseen(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(given("One", &[], &[]));
    app.changes_what_is_given();
    app.clicks("instructions text");
    app.types("Mine");
    app.changes_what_is_given();
    assert!(app.sees("save instructions"));
    // Somebody else saves others while none is open.
    app.settings(crate::settings::Section::Appearance);
    engine.borrow_mut().context.instructions = "Two".into();
    app.changes_what_is_given();
    assert!(app.sees("keep my instructions") && !app.sees("save instructions"));
    app.clicks("take their instructions");
    // Saved or given up, nothing waits any more.
    app.changes_what_is_given();
    assert!(!app.sees("save instructions") && !app.sees("keep my instructions"));
}

#[gpui::test]
fn skills_stand_beside_each_other_as_far_as_there_is_room(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_made(given("", &[], &["A", "B", "C", "D", "E", "F", "G", "H"]));
    app.clicks("tab Context");
    app.plays(1_000);
    assert_eq!(app.top_of("skill A"), app.top_of("skill B"));
    assert!(app.top_of("skill A") < app.top_of("skill H"));
}

#[gpui::test]
fn a_folder_of_another_computer_is_named_by_its_path(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(given("", &[], &[]));
    app.store
        .update(app.cx, |store, _| store.remote = Some("box".into()));
    app.clicks("tab Context");
    app.clicks("add context");
    app.cx.simulate_keystrokes("down down enter");
    app.plays(1_000);
    app.types("/srv/photos");
    app.cx.simulate_keystrokes("enter");
    app.plays(1_000);
    assert_eq!(engine.borrow().context.folders[0].path, "/srv/photos");
    assert!(app.sees("folder photos"));
}

#[gpui::test]
fn a_folder_of_this_computer_is_picked(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(given("", &[], &[]));
    app.clicks("tab Context");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_string_lossy().into_owned();
    // The first time it is left without one.
    for keys in ["escape", "secondary-enter"] {
        app.clicks("add context");
        app.cx.simulate_keystrokes("down down enter");
        app.plays(1_000);
        app.types(&path);
        assert!(engine.borrow().context.folders.is_empty());
        app.cx.simulate_keystrokes(keys);
        app.plays(1_000);
    }
    assert_eq!(engine.borrow().context.folders[0].path, path);
}
