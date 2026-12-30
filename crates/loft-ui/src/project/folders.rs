// Changed for Aere Agents: new here.
//! What can be done with one of the folders a project works in, wherever it is shown.

use crate::store::AppStore;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::{App, Window};
use loft_protocol::WorkFolder;
use std::rc::Rc;

pub(crate) const MISSING: &str = "Can\u{2019}t find this folder";
/// Without saved versions there can be no copies of it, or it is worked right in.
pub(crate) const SHARED: &str = "Threads share this folder";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Act {
    Show,
    /// The person says where it is now.
    Locate,
    Copies(bool),
    Remove,
}

/// How its threads work in it.
pub(crate) fn copies(own_copy: bool) -> &'static str {
    match own_copy {
        true => "Own copy per thread",
        false => "Work right in it",
    }
}

/// Where it is on the disk of the computer the engine is on.
#[derive(Clone, Copy)]
pub(crate) struct Place {
    pub is_missing: bool,
    /// This window's computer isn't that one, and can't show it.
    pub is_elsewhere: bool,
}

impl Place {
    pub fn of(folder: &str, store: &AppStore) -> Self {
        Self {
            is_missing: store.is_folder_missing(folder),
            is_elsewhere: store.is_elsewhere(),
        }
    }

    /// What a press on it does.
    pub fn opens(self) -> Option<Act> {
        match self {
            Self {
                is_missing: true, ..
            } => Some(Act::Locate),
            Self {
                is_elsewhere: true, ..
            } => None,
            _ => Some(Act::Show),
        }
    }
}

pub(crate) type Acts = Rc<dyn Fn(Act, &mut Window, &mut App)>;

fn item(words: &'static str, act: Act, acts: &Acts) -> PopupMenuItem {
    let acts = acts.clone();
    PopupMenuItem::new(words).on_click(move |_, window, cx| acts(act, window, cx))
}

pub(crate) fn copies_menu(mut menu: PopupMenu, folder: &WorkFolder, acts: &Acts) -> PopupMenu {
    for own_copy in [true, false] {
        let item = item(copies(own_copy), Act::Copies(own_copy), acts);
        menu = menu.item(item.checked(folder.own_copy == own_copy));
    }
    menu
}

pub(crate) fn menu(
    mut menu: PopupMenu,
    folder: &WorkFolder,
    place: Place,
    acts: &Acts,
) -> PopupMenu {
    if !place.is_elsewhere {
        let show = item(crate::workspace::SHOW_IN, Act::Show, acts);
        menu = menu.item(show.disabled(place.is_missing));
    }
    if place.is_missing {
        menu = menu.item(item("Locate…", Act::Locate, acts));
    }
    if place.opens().is_some() {
        menu = menu.separator();
    }
    if folder.is_git {
        menu = copies_menu(menu, folder, acts).separator();
    }
    menu.item(item("Remove from Project", Act::Remove, acts))
}
