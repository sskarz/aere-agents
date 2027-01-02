// Changed for Aere Agents: new here.
//! The person's projects in the command bar: a row that opens each, and one that deletes it once "delete" is typed, as in today's
//! app.

use super::Entry;
use crate::store::AppStore;
use gpui_kit::assets::IconName;
use gpui_kit::component::command::CommandItem;
use gpui_kit::{App, Entity, SharedString};
use loft_protocol::{Doomed, ProjectId};
use std::rc::Rc;

/// What a row does with its project.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Does {
    Opens,
    Deletes,
}

/// What is asked of a project of this name, by what was typed (already trimmed
/// and lowercased), and whether it is asked for by its name. ("project" lists
/// them all, "delete project" too.)
fn asked_lower(typed: &str, name: &str) -> Option<(Does, bool)> {
    if typed.is_empty() {
        return None;
    }
    let name = name.to_lowercase();
    let lists = |words: &str| words.chars().count() >= 4 && "projects".starts_with(words);
    if let Some(rest) = typed.strip_prefix("delete ") {
        // ("delete project web" and "delete web".)
        let rest = rest.trim();
        let named = (rest.strip_prefix("projects")).or(rest.strip_prefix("project"));
        let named = named.map_or(rest, str::trim);
        let is_named = !named.is_empty() && name.contains(named);
        return (is_named || named.is_empty()).then_some((Does::Deletes, is_named));
    }
    // ("open web" and "open project web" say the same.)
    let what = typed.strip_prefix("open ").map_or(typed, str::trim);
    let is_named = |words: &str| !words.is_empty() && name.contains(words);
    let after = what.strip_prefix("project ").map(str::trim);
    let is_named = is_named(what) || after.is_some_and(is_named);
    (is_named || lists(what)).then_some((Does::Opens, is_named))
}

#[cfg(test)]
fn asked(typed: &str, name: &str) -> Option<(Does, bool)> {
    asked_lower(&typed.trim().to_lowercase(), name)
}

/// The rows for what is typed.
pub(super) fn rows(store: &Entity<AppStore>, typed: &str, cx: &App) -> Vec<Entry> {
    let typed_lower = typed.trim().to_lowercase();
    if typed_lower.is_empty() {
        return Vec::new();
    }
    let shown = store.read(cx);
    let projects = shown.workspace.projects.iter();
    let projects = projects.filter(|project| !shown.is_chats(project) && !project.is_archived);
    let asked =
        projects.filter_map(|project| Some((project, asked_lower(&typed_lower, &project.name)?)));
    let mut asked: Vec<_> = asked.collect();
    // (Return is for the first.)
    asked.sort_by_key(|(_, (_, is_named))| !is_named);
    let rows = asked.into_iter();
    rows.map(|(project, (does, _))| row(project.id.clone(), &project.name, does, typed))
        .collect()
}

fn row(id: ProjectId, name: &str, does: Does, typed: &str) -> Entry {
    let (words, icon) = match does {
        Does::Opens => ("Open project", IconName::FolderOpen),
        Does::Deletes => ("Delete project…", IconName::Trash),
    };
    let label = SharedString::from(format!("{name}: {words}"));
    let shown = SharedString::from(name.to_owned());
    let item = CommandItem::new()
        .label(label.clone())
        // (`asked` has looked at what is typed; the list looks once more by itself.)
        .keywords([typed.to_owned()])
        .child(move |_, cx| super::with_note(icon, &shown, words, cx));
    let run = move |view: &mut crate::workspace::WorkspaceView,
                    _: &mut gpui_kit::Window,
                    cx: &mut gpui_kit::Context<crate::workspace::WorkspaceView>| {
        let id = id.clone();
        match does {
            Does::Opens => view.store.update(cx, |s, cx| s.open_project(id, cx)),
            Does::Deletes => {
                let what = vec![Doomed::Project { project_id: id }];
                crate::workspace::deleting::delete(&view.store, what, cx)
            }
        }
    };
    Entry {
        name: label,
        item,
        run: Rc::new(run),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_is_asked_for_by_its_name_or_as_one_of_them() {
        for typed in [
            "web",
            "Website",
            "proj",
            "project",
            "projects",
            "open web",
            "open project web",
            "project web",
        ] {
            let does = asked(typed, "Website").map(|(does, _)| does);
            assert_eq!(does, Some(Does::Opens), "{typed}");
        }
        for typed in ["", "pro", "garden", "open", "new project", "project garden"] {
            assert_eq!(asked(typed, "Website"), None, "{typed}");
        }
    }

    #[test]
    fn it_is_deleted_only_once_that_is_typed() {
        for typed in [
            "delete w",
            "delete project",
            "Delete projects",
            "delete web",
            "delete project web",
        ] {
            let does = asked(typed, "Website").map(|(does, _)| does);
            assert_eq!(does, Some(Does::Deletes), "{typed}");
        }
        for typed in [
            "delete",
            "del",
            "delete p",
            "delete proj",
            "delete project garden",
        ] {
            assert_eq!(asked(typed, "Website"), None, "{typed}");
        }
    }

    #[test]
    fn a_name_comes_before_the_rest() {
        assert_eq!(asked("proj", "Project X"), Some((Does::Opens, true)));
        assert_eq!(asked("proj", "Website"), Some((Does::Opens, false)));
        assert_eq!(asked("delete pro", "Promo"), Some((Does::Deletes, true)));
    }
}
