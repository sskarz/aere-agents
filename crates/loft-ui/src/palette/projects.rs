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

/// What is asked of a project of this name, by what was typed. (By its name, or "project" lists them all.)
fn asked(typed: &str, name: &str) -> Option<Does> {
    let typed = typed.trim().to_lowercase();
    let name = name.to_lowercase();
    let lists = |words: &str| words.chars().count() >= 4 && "projects".starts_with(words);
    if let Some(rest) = typed.strip_prefix("delete ") {
        // ("delete project web" and "delete web".)
        let rest = rest.trim();
        let named = (rest.strip_prefix("projects")).or(rest.strip_prefix("project"));
        let named = named.map_or(rest, str::trim);
        let all = rest.is_empty() || "projects".starts_with(rest);
        return (all || named.is_empty() || name.contains(named)).then_some(Does::Deletes);
    }
    // ("open web" and "open project web" say the same.)
    let what = typed.strip_prefix("open ").map_or(&*typed, str::trim);
    let is_named = |words: &str| !words.is_empty() && name.contains(words);
    let after = what.strip_prefix("project ").map(str::trim);
    (is_named(what) || lists(what) || after.is_some_and(is_named)).then_some(Does::Opens)
}

/// The rows for what is typed.
pub(super) fn rows(store: &Entity<AppStore>, typed: &str, cx: &App) -> Vec<Entry> {
    let shown = store.read(cx);
    let projects = shown.workspace.projects.iter();
    let projects = projects.filter(|project| !shown.is_chats(project) && !project.is_archived);
    let asked = projects.filter_map(|project| Some((project, asked(typed, &project.name)?)));
    asked
        .map(|(project, does)| row(project.id.clone(), &project.name, does, typed))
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
            "web", "Website", "proj", "project", "projects", "open web", "open project web",
            "project web",
        ] {
            assert_eq!(asked(typed, "Website"), Some(Does::Opens), "{typed}");
        }
        for typed in ["", "pro", "garden", "open", "new project", "project garden"] {
            assert_eq!(asked(typed, "Website"), None, "{typed}");
        }
    }

    #[test]
    fn it_is_deleted_only_once_that_is_typed() {
        for typed in [
            "delete p", "delete project", "Delete projects", "delete web", "delete project web",
        ] {
            assert_eq!(asked(typed, "Website"), Some(Does::Deletes), "{typed}");
        }
        for typed in ["delete", "del", "delete garden", "delete project garden"] {
            assert_eq!(asked(typed, "Website"), None, "{typed}");
        }
    }
}
