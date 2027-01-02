// Changed for Aere Agents: new here.
//! What the person gives a project: in the Context tab, and where it is changed.

use super::*;
use crate::project::given::whose;
use crate::settings::project_card::{self, Page};
use gpui_kit::component::WindowExt as _;
use loft_protocol::{ContextChange, Event, PickedFolder, ProjectId};
use std::path::PathBuf;

pub(super) fn skill(name: &str) -> ProjectSkill {
    ProjectSkill {
        also_in: Vec::new(),
        id: name.to_lowercase(),
        name: name.into(),
        description: format!("About {name}"),
        is_on: true,
        problem: None,
        path: format!("/skills/{name}"),
    }
}

/// A `Site` has saved versions.
pub(super) fn folder(path: &str) -> WorkFolder {
    let is_git = path.contains("Site");
    WorkFolder {
        path: path.into(),
        own_copy: is_git,
        is_git,
    }
}

pub(super) fn given(instructions: &str, folders: &[&str], skills: &[&str]) -> Kept {
    Kept {
        context: ProjectContext {
            instructions: instructions.into(),
            skills: skills.iter().map(|name| skill(name)).collect(),
            ..ProjectContext::default()
        },
        folders: folders.iter().map(|path| folder(path)).collect(),
        ..Kept::default()
    }
}

impl Kept {
    pub(super) fn given(&self) -> Response {
        Response::ProjectContext {
            context: self.context.clone(),
        }
    }

    /// (What is on a disk that is `away` isn't there.)
    pub(super) fn look_at(&self, path: &str) -> Response {
        let place = self.folders.iter().position(|folder| folder.path == path);
        let found = loft_protocol::FoundFolder {
            path: path.into(),
            is_git: path.contains("Site"),
            needs_tools: false,
            changed_at_ms: place.map(|place| place as i64 + 1),
        };
        let folders = (!path.contains("away")).then_some(found);
        Response::Folders {
            folders: folders.into_iter().collect(),
        }
    }

    pub(super) fn works_in(
        &mut self,
        picked: Option<&[PickedFolder]>,
        over: Option<&[WorkFolder]>,
    ) -> Result<Response, ErrorBody> {
        let Some(picked) = picked else {
            return Ok(self.project());
        };
        if over.is_some_and(|over| *over != *self.folders) {
            let Response::Project { project } = self.project() else {
                unreachable!()
            };
            return Ok(Response::ProjectChanged { project });
        }
        let had = std::mem::take(&mut self.folders);
        let known: Vec<_> = had.iter().chain(&self.folders_gone).cloned().collect();
        let mut now = Vec::new();
        for one in picked {
            let known = known.iter().find(|folder| folder.path == one.path);
            // (As the engine: one that is away can't be added, only put back.)
            if self.refuses || known.is_none() && one.path.contains("away") {
                self.folders = had;
                return Err(ErrorBody::new(ErrorCode::Conflict, "it isn't there"));
            }
            let mut folder = known.cloned().unwrap_or_else(|| folder(&one.path));
            folder.own_copy = one.own_copy.unwrap_or(folder.own_copy) && folder.is_git;
            now.push(folder);
        }
        self.folders_gone.extend(had);
        self.folders = now;
        Ok(self.project())
    }

    fn project(&self) -> Response {
        read(json!({"kind": "project", "project": {
            "id": "p", "name": "Garden", "root_path": "/", "created_at_ms": 0, "folders": self.folders,
        }}))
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
            ContextChange::SaveTool { .. }
            | ContextChange::TurnTool { .. }
            | ContextChange::RemoveTool { .. }
            | ContextChange::RestoreTool { .. }
            | ContextChange::SignOutOfTool { .. } => self.changes_tools(change),
            ContextChange::TurnPlugin { .. }
            | ContextChange::RemovePlugin { .. }
            | ContextChange::RestorePlugin { .. }
            | ContextChange::SavePluginKeys { .. } => self.changes_plugins(change),
            ContextChange::TurnAgents { parts, is_on } => self.turns_agents(parts, *is_on),
            ContextChange::AgentsMay { may } => has.agents_may = *may,
        }
        Ok(())
    }
}

impl Shown<'_> {
    /// Another window changed what the project is given.
    pub(super) fn is_given(&mut self) {
        self.hears_that(Event::ProjectContextChanged {
            project_id: ProjectId("p".into()),
        });
    }

    /// The project's settings, at this page. Those that were open are gone, with nobody asked.
    pub(super) fn sets_up(&mut self, page: Page) {
        self.sets_up_that("p", page);
    }

    pub(super) fn sets_up_that(&mut self, project: &str, page: Page) {
        self.closes_everything();
        let store = self.store.clone();
        self.cx.update(|window, cx| {
            let project = ProjectId(project.into());
            project_card::show(store, project, page, window, cx);
        });
        self.settles();
    }

    /// Whatever moves has arrived. (It begins to with the picture it is first in.)
    pub(super) fn settles(&mut self) {
        self.draws();
        self.waits(1_000);
        self.draws();
    }

    pub(super) fn closes_everything(&mut self) {
        let is_open = self.cx.update(|window, cx| {
            let is_open = window.has_active_dialog(cx);
            window.close_all_dialogs(cx);
            is_open
        });
        if is_open {
            self.settles();
        }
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

/// The keys go from the search to the list and through all of it, and Return, ⌘↓ and ⌫ are for the one with the red line.
#[gpui::test]
fn the_arrows_go_through_the_context_tab(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let mut kept = given("Be brief", &["/w/Alpha"], &["Letters"]);
    kept.notes = notes(&["Middle", "Other"]).notes;
    let engine = app.has_made(kept);
    app.clicks("tab Context");
    app.clicks("search context");
    app.keys_and_waits("down");
    let order = [
        "context keys on instructions",
        "context keys on letters",
        "context keys on marketplace",
        "context keys on Other.md",
        "context keys on /w/Alpha",
        "context keys on Middle.md",
    ];
    let marked = |app: &mut Shown| {
        let on: Vec<_> = order.into_iter().filter(|what| app.sees(what)).collect();
        assert!(on.len() < 2, "{on:?}");
        on.first().copied()
    };
    for (ix, what) in order.into_iter().enumerate() {
        assert_eq!(marked(&mut app), Some(what), "{ix}");
        app.keys_and_waits("down");
    }
    assert_eq!(marked(&mut app), Some(order[5]), "it stays on the last");
    // ⌫: what took its place has the line, and never one of another kind.
    app.keys_and_waits("backspace");
    let has = |name: &str| {
        let engine = engine.borrow();
        engine.notes.iter().any(|(file, _)| file.contains(name))
    };
    assert!(!has("Middle") && has("Other"));
    assert_eq!(marked(&mut app), Some(order[3]));
    app.waits(1_100);
    // Return renames a note, ⌘↓ opens it, and the keys are the list's again after either.
    app.keys_and_waits("enter");
    assert!(app.sees("name field"));
    app.types("Uno");
    app.keys_and_waits("enter");
    assert!(has("Uno") && !app.sees("name field"));
    assert!(app.sees("context keys on Uno.md"));
    app.keys_and_waits("secondary-down");
    assert!(app.sees("what a note says"));
    // Let the top-right delete Undo toast dismiss so it doesn't intercept the Edit button.
    app.waits(9_000);
    app.clicks("edit note");
    app.types("More");
    app.keys_and_waits("secondary-enter");
    assert!(!app.sees("what a note says"));
    assert!(app.sees("context keys on Uno.md"));
    app.waits(1_100);
    app.keys_and_waits("backspace");
    assert!(engine.borrow().notes.is_empty());
    // Nothing of its kind is left: a second one takes nothing.
    app.waits(1_100);
    app.keys_and_waits("backspace");
    assert_eq!(engine.borrow().context.skills.len(), 1);
    assert_eq!(engine.borrow().folders.len(), 1);
    // The skill, with Undo.
    app.waits(1_100);
    app.keys_and_waits("down down backspace");
    assert!(engine.borrow().context.skills.is_empty());
    assert!(app.sees("undo folder"));
    app.clicks("undo folder");
    app.settles();
    assert_eq!(engine.borrow().context.skills.len(), 1);
    assert!(!app.sees("undo folder"));
    // Over the first is the field.
    app.keys_and_waits("up up up up");
    app.types("alp");
    assert!(app.sees("folder Alpha") && !app.sees("instructions"));
}

/// The keyboard stays in the list: what the arrows are on is told.
#[gpui::test]
fn a_reader_hears_where_the_arrows_are(cx: &mut TestAppContext) {
    let mut app = Shown::listening(cx);
    app.has_made(given("Be brief", &["/w/Alpha"], &["Letters"]));
    app.reader_presses("Context");
    // (Tab comes to the list after the tab's own button, which is called the same.)
    let comes = |app: &mut Shown| {
        app.cx.simulate_keystrokes("tab");
        app.has_keys() == "Context"
    };
    let times = (0..80).filter(|_| comes(&mut app)).take(2).count();
    assert_eq!(times, 2);
    for name in ["Instructions", "Letters", "Marketplace", "Alpha"] {
        app.cx.simulate_keystrokes("down");
        let told = app.tree().told();
        assert!(
            told.iter().any(|(_, words)| words == name),
            "{name}: {told:?}, the keys are in {:?}",
            app.has_keys()
        );
    }
}

/// Held down, or pressed again before anybody saw what stands there now, ⌫ takes out one. Each has its Undo.
#[gpui::test]
fn what_is_taken_out_by_the_keys_all_comes_back(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(given("", &["/w/Alpha", "/w/Beta", "/w/Gamma"], &[]));
    app.clicks("tab Context");
    app.clicks("search context");
    app.keys_and_waits("down down down");
    let count = || engine.borrow().folders.len();
    for _ in 0..50 {
        app.cx.simulate_keystrokes("backspace");
        app.waits(30);
    }
    assert_eq!(count(), 2);
    app.waits(1_100);
    app.keys_and_waits("backspace");
    assert_eq!(count(), 1);
    app.clicks("undo folder");
    app.settles();
    app.clicks("undo folder");
    app.settles();
    assert_eq!(count(), 3);
    assert!(!app.sees("undo folder"));
}

#[gpui::test]
fn escape_closes_the_search_of_the_context_tab(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_made(given("", &["/w/Garden", "/w/House"], &[]));
    app.clicks("tab Context");
    app.clicks("search context");
    app.types("garden");
    assert!(!app.sees("folder House"));
    app.keys_and_waits("escape");
    assert!(app.sees("folder House"));
    // Nothing is typed into it any more.
    app.types("garden");
    assert!(app.sees("folder House"));
}

#[gpui::test]
fn the_filter_shows_one_kind(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let mut kept = given("", &["/w/House"], &["Letters"]);
    kept.notes = notes(&["Other"]).notes;
    app.has_made(kept);
    app.clicks("tab Context");
    let kinds = ["skill Letters", "folder House", "note Other"];
    for (steps, shown) in [(3, 0), (4, 1), (5, 2)] {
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
    // It may be on a disk that is away.
    let engine = app.has_made(given("", &["/w/Garden", "/away/House"], &[]));
    app.clicks("tab Context");
    app.clicks("options House");
    app.keys_and_waits("up enter");
    assert_eq!(engine.borrow().folders.len(), 1);
    assert!(!app.sees("folder House"));
    // It is offered where it was.
    assert!(app.top_of("undo folder") > app.top_of("folder Garden"));
    // Not while the engine is away, but then it can be tried again.
    engine.borrow_mut().is_away = true;
    app.clicks("undo folder");
    engine.borrow_mut().is_away = false;
    app.clicks("undo folder");
    // As it was: it isn't a new one.
    assert_eq!(engine.borrow().folders[1], folder("/away/House"));
    assert!(app.sees("folder House") && !app.sees("undo folder"));
}

#[gpui::test]
fn folders_dropped_on_the_tab_are_added(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(given("", &["/w/House"], &[]));
    app.clicks("tab Context");
    // One can't be added, and a file isn't one.
    let place = tempfile::tempdir().unwrap();
    let paths = ["away", "Site", "file"].map(|name| place.path().join(name));
    std::fs::create_dir(&paths[0]).unwrap();
    std::fs::create_dir(&paths[1]).unwrap();
    std::fs::write(&paths[2], "").unwrap();
    let position = app.cx.debug_bounds("folder House").unwrap().center();
    let dropped = gpui::ExternalPaths(paths.iter().cloned().collect());
    app.cx.simulate_event(gpui::FileDropEvent::Entered {
        position,
        paths: dropped,
    });
    app.cx
        .simulate_event(gpui::FileDropEvent::Submit { position });
    app.settles();
    let now: Vec<_> = (engine.borrow().folders.iter())
        .map(|f| PathBuf::from(&f.path))
        .collect();
    assert_eq!(now, [PathBuf::from("/w/House"), paths[1].clone()]);
    assert!(app.sees("folder Site") && !app.sees("folder away"));
}

#[gpui::test]
fn a_folder_can_be_had_back_for_a_while_only(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_made(given("", &["/w/House"], &[]));
    app.clicks("tab Context");
    app.clicks("options House");
    app.keys_and_waits("up enter");
    app.waits(9_000);
    app.draws();
    assert!(!app.sees("undo folder"));
}

/// A try that failed gives the whole time again, and no more than that.
#[gpui::test]
fn what_couldnt_be_had_back_can_be_tried_for_as_long_again(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(given("", &["/w/House"], &["Letters"]));
    for (page, name) in [
        (Page::Folders, "options House"),
        (Page::Tools, "options Letters"),
    ] {
        app.sets_up(page);
        app.clicks(name);
        app.cx.simulate_keystrokes("up enter");
        app.draws();
        app.waits(6_000);
        engine.borrow_mut().is_away = true;
        app.clicks("undo removal");
        engine.borrow_mut().is_away = false;
        app.waits(6_000);
        assert!(app.sees("undo removal"), "{name}");
        app.waits(3_000);
        assert!(!app.sees("undo removal"), "{name}");
    }
}

/// What can't be read is said, and the rest stays.
#[gpui::test]
fn a_problem_hides_nothing_else(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let mut kept = given("", &[], &["Letters"]);
    kept.notes = notes(&["Other"]).notes;
    kept.is_without_context = true;
    let engine = app.has_made(kept);
    app.clicks("tab Context");
    assert!(app.sees("what is wrong with it") && app.sees("note Other"));
    engine.borrow_mut().is_without_context = false;
    app.is_given();
    assert!(!app.sees("what is wrong with it") && app.sees("skill Letters"));
    engine.borrow_mut().context.problem = Some("The list is damaged".into());
    app.is_given();
    assert!(app.sees("what is wrong with it") && app.sees("skill Letters"));
    app.sets_up(Page::Tools);
    assert!(app.sees("what is wrong with it") && app.sees("turn Letters"));
}

/// Nothing else changed: that it can be read again is news by itself.
#[gpui::test]
fn a_problem_that_is_over_goes(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(given("One", &[], &[]));
    app.sets_up(Page::General);
    for is_without in [true, false] {
        engine.borrow_mut().is_without_context = is_without;
        app.is_given();
        assert_eq!(app.sees("what is wrong with it"), is_without);
        assert!(app.sees("instructions text"));
    }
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
    app.sets_up(Page::General);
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

/// A field of several lines doesn't keep Tab, and nothing is written into it.
#[gpui::test]
fn tab_leaves_the_field_for_instructions(cx: &mut TestAppContext) {
    let mut app = Shown::listening(cx);
    app.has_made(given("Be brief", &[], &[]));
    app.sets_up(Page::General);
    for _ in 0..12 {
        app.cx.simulate_keystrokes("tab");
        if app.has_keys() == "Instructions" {
            break;
        }
    }
    app.cx.simulate_keystrokes("shift-tab");
    assert_eq!(app.has_keys(), "Name");
    app.cx.simulate_keystrokes("tab");
    assert_eq!(app.has_keys(), "Instructions");
    app.cx.simulate_keystrokes("tab");
    assert_ne!(app.has_keys(), "Instructions");
    assert!(!app.sees("save instructions"), "nothing was written");
}

#[gpui::test]
fn what_somebody_else_wrote_is_never_written_over_unseen(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(given("One", &[], &[]));
    app.sets_up(Page::General);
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
fn words_changed_back_are_nobodys_against_anybodys(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(given("One", &[], &[]));
    app.sets_up(Page::General);
    app.clicks("instructions text");
    app.types("x");
    engine.borrow_mut().context.instructions = "Two".into();
    app.is_given();
    assert!(app.sees("keep my instructions"));
    app.cx.simulate_keystrokes("backspace");
    app.draws();
    assert!(!app.sees("keep my instructions") && !app.sees("save instructions"));
    // It follows again: what is written now goes over the new ones.
    app.types("y");
    app.clicks("save instructions");
    let words = engine.borrow().context.instructions.clone();
    assert!(words.contains("Two") && words.contains('y'), "{words}");
}

#[gpui::test]
fn what_is_written_while_it_is_saved_is_saved_next(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(given("", &[], &[]));
    app.sets_up(Page::General);
    app.clicks("instructions text");
    app.types("One");
    built::is_on_its_way();
    app.clicks("save instructions");
    app.clicks("instructions text");
    app.cx.simulate_keystrokes("end");
    app.types(" two");
    built::arrives();
    app.draws();
    assert_eq!(engine.borrow().context.instructions, "One");
    assert!(!app.sees("keep my instructions"));
    app.clicks("save instructions");
    assert_eq!(engine.borrow().context.instructions, "One two");
    assert!(!app.sees("save instructions"));
}

/// The engine was asked just before something was saved, and answers after.
#[gpui::test]
fn a_late_answer_brings_nothing_old_back(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(given("Old", &[], &[]));
    app.sets_up(Page::General);
    app.clicks("instructions text");
    app.types("!");
    built::is_on_its_way();
    app.is_given();
    built::but_no_more();
    app.clicks("save instructions");
    let saved = engine.borrow().context.instructions.clone();
    built::arrives();
    app.draws();
    assert!(!app.sees("save instructions") && !app.sees("keep my instructions"));
    app.clicks("instructions text");
    app.types("?");
    app.clicks("save instructions");
    let words = engine.borrow().context.instructions.clone();
    assert!(
        words.contains('!') && words.contains('?'),
        "{saved}, {words}"
    );
}

/// Instructions saved here, and by somebody else right after.
#[gpui::test]
fn what_came_right_after_a_save_is_shown(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(given("", &[], &[]));
    app.sets_up(Page::General);
    app.clicks("instructions text");
    app.types("Mine");
    built::is_on_its_way();
    app.clicks("save instructions");
    built::but_no_more();
    engine.borrow_mut().context.instructions = "Theirs".into();
    app.is_given();
    built::arrives();
    app.draws();
    assert!(!app.sees("save instructions") && !app.sees("keep my instructions"));
    app.clicks("instructions text");
    app.types("x");
    app.clicks("save instructions");
    let words = engine.borrow().context.instructions.clone();
    assert!(words.contains("Theirs"), "{words}");
}

#[gpui::test]
fn what_couldnt_be_saved_stays_in_the_field(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(given("One", &[], &[]));
    app.sets_up(Page::General);
    app.clicks("instructions text");
    app.types("Mine");
    for is_away in [false, true] {
        engine.borrow_mut().is_away = is_away;
        engine.borrow_mut().refuses = !is_away;
        app.clicks("save instructions");
        assert!(app.sees("why not"), "it says so");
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
    app.sets_up(Page::Tools);
    assert!(app.sees("whose Letters: This project only"));
    app.clicks("turn Letters");
    assert!(app.sees("whose Letters: Off · chats don’t load it"));
    assert!(!engine.borrow().context.skills[0].is_on);
    app.clicks("options Letters");
    app.cx.simulate_keystrokes("up up enter");
    app.draws();
    assert!(engine.borrow().context.skills[0].is_on);
    app.clicks("options Letters");
    app.cx.simulate_keystrokes("up enter");
    app.draws();
    assert_eq!(engine.borrow().context.skills.len(), 1);
    assert!(app.top_of("undo removal") < app.top_of("options Maths"));
    app.clicks("undo removal");
    let has = |name: &str| {
        engine
            .borrow()
            .context
            .skills
            .iter()
            .any(|s| s.name == name)
    };
    assert!(has("Letters") && app.sees("options Letters") && !app.sees("undo removal"));
    app.clicks("page Folders");
    app.plays(1_000);
    app.clicks("options House");
    app.cx.simulate_keystrokes("up enter");
    app.draws();
    assert!(engine.borrow().folders.is_empty());
    app.clicks("undo removal");
    assert_eq!(engine.borrow().folders.len(), 1);
}

/// By a right-click in the Context tab, as on the Mac.
#[gpui::test]
fn instructions_and_a_skill_are_taken_out_there_and_had_back(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(given("Be kind", &[], &["Letters"]));
    app.clicks("tab Context");
    let does = |app: &mut Shown, what: &'static str, keys: &str| {
        app.clicks_right(what);
        app.cx.simulate_keystrokes(keys);
        app.draws();
    };
    does(&mut app, "instructions", "up enter");
    assert_eq!(engine.borrow().context.instructions, "");
    app.clicks("undo folder");
    assert_eq!(engine.borrow().context.instructions, "Be kind");
    does(&mut app, "skill Letters", "up up enter");
    assert!(!engine.borrow().context.skills[0].is_on);
    does(&mut app, "skill Letters", "up enter");
    assert!(engine.borrow().context.skills.is_empty());
    app.clicks("undo folder");
    assert!(app.sees("skill Letters"));
    // With nothing to delete, the menu's only line leads to the settings.
    engine.borrow_mut().context.instructions = String::new();
    app.is_given();
    does(&mut app, "instructions", "up enter");
    app.plays(1_000);
    assert!(app.is_set_up());
}

/// The card goes by the window's own engine: another computer's project is set up as one from here is.
#[gpui::test]
fn a_window_on_another_computer_sets_its_projects_up(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(given("One", &["/w/House"], &["Letters"]));
    app.store
        .update(app.cx, |store, _| store.remote = Some("box".into()));
    app.clicks("tab Context");
    app.clicks("instructions");
    app.plays(1_000);
    app.clicks("instructions text");
    app.types("Mine");
    app.clicks("save instructions");
    assert!(engine.borrow().context.instructions.contains("Mine"));
    app.closes_everything();
    // A skill leads to the skills.
    app.clicks("skill Letters");
    app.plays(1_000);
    app.clicks("turn Letters");
    assert!(!engine.borrow().context.skills[0].is_on);
    // Nothing there opens or shows what is on that one's disk: the menus begin with what else can be done.
    let first = |app: &mut Shown| {
        app.cx.simulate_keystrokes("down enter");
        app.draws();
    };
    app.clicks("options Letters");
    first(&mut app);
    assert!(engine.borrow().context.skills[0].is_on);
    app.clicks("page Folders");
    app.plays(1_000);
    app.clicks("options House");
    first(&mut app);
    assert!(engine.borrow().folders.is_empty());
}

/// The window with the settings was closed, say.
#[gpui::test]
fn what_isnt_saved_waits_and_goes_over_nothing_unseen(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(given("One", &[], &[]));
    app.sets_up(Page::General);
    app.clicks("instructions text");
    app.types("Mine");
    app.sets_up(Page::General);
    assert!(app.sees("save instructions"));
    // Somebody else saves others while none is open.
    app.closes_everything();
    engine.borrow_mut().context.instructions = "Two".into();
    app.sets_up(Page::General);
    assert!(app.sees("keep my instructions") && !app.sees("save instructions"));
    app.clicks("take their instructions");
    // Saved or given up, nothing waits any more.
    app.sets_up(Page::General);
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
    assert_eq!(engine.borrow().folders[0].path, "/srv/photos");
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
        assert!(engine.borrow().folders.is_empty());
        app.cx.simulate_keystrokes(keys);
        app.plays(1_000);
    }
    assert_eq!(engine.borrow().folders[0].path, path);
}

#[test]
fn a_skill_says_which_agents_have_it_anyway() {
    let mut letters = skill("Letters");
    let of = |agents: &[&str]| agents.iter().map(|it| HarnessId((*it).into())).collect();
    letters.also_in = of(&[HarnessId::CODEX]);
    assert_eq!(whose(&letters), "Codex has it in every chat anyway");
    letters.also_in = of(&[HarnessId::CLAUDE, HarnessId::CODEX]);
    letters.is_on = false;
    let both = "Off · Claude Code and Codex have it in every chat anyway";
    assert_eq!(whose(&letters), both);
}

#[gpui::test]
fn saved_instructions_say_who_gets_them_until_the_next_word(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(given("Be kind", &[], &[]));
    app.sets_up(Page::General);
    app.clicks("instructions text");
    app.cx.simulate_input("Mine");
    app.draws();
    assert!(!app.sees("instructions are saved"));
    app.clicks("save instructions");
    assert!(engine.borrow().context.instructions.contains("Mine"));
    assert!(app.sees("instructions are saved"));
    app.clicks("instructions text");
    app.cx.simulate_input("!");
    app.draws();
    assert!(!app.sees("instructions are saved"));
    // Nothing is left of them: no chat starts with any.
    app.cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-a backspace"
    } else {
        "ctrl-a backspace"
    });
    app.clicks("save instructions");
    assert_eq!(engine.borrow().context.instructions, "");
    assert!(app.sees("instructions are saved") && !app.sees("new chats start with these"));
}
